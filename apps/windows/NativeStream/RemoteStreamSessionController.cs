// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Coordinates RustDesk / Moonlight / LocalPreview sessions between WinUI 3 main shell
// (auth/error dialogs, clipboard, tool launchers) and the pure Win32 DirectFlipStreamWindow.

using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Views;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.NativeStream;

internal sealed class RemoteStreamSessionController : ISessionHandle
{
    private const uint MB_YESNO = 0x00000004;
    private const uint MB_ICONQUESTION = 0x00000020;
    private const int IDYES = 6;
    private const long StaleFrameGuardThresholdMs = 5000;
    private const long SleepJumpResetThresholdMs = 3000;

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int MessageBoxW(IntPtr hwnd, string text, string caption, uint type);

    private readonly ActiveStreamSession _session;
    private readonly AppShellController _shell;
    private readonly WindowsDiagnosticsManager _diagnostics;
    private readonly DispatcherQueue _dispatcher;
    private readonly Func<XamlRoot?> _getDialogXamlRoot;
    private readonly Action _activateMainWindow;
    private readonly Action<ISessionHandle> _onClosed;
    private readonly Action<DeviceItem, KfrRdSessionMode> _openTool;
    private readonly Func<bool>? _hasOpenToolWindows;
    private readonly DispatcherTimer _statsTimer = new() { Interval = TimeSpan.FromMilliseconds(250) };
    private readonly SemaphoreSlim _presetChange = new(1);
    private readonly RemoteHardwareCursorCache _cursorMetadataCache = new();
    private readonly WindowsGamepadForwarder _gamepad;

    private KfrRdTarget? _target;
    private DirectFlipStreamWindow? _window;
    private RustDeskStreamFrames? _frames;
    private RustDeskInput? _input;
    private RemoteClipboardSync? _clipboard;
    private FileTransferBatch? _dropBatch;
    private ContentDialog? _activeDialog;
    private KfrRdEvent? _pendingChallenge;

    private ulong _rdSession;
    private int _renderGeneration = 1;
    private int _mediaAttempt;
    private int _displayRefreshHz;
    private string _activePreset;
    private int _activeTargetFps;
    private int _activeBitrateMbps;
    private string _activeTransportMode = "auto";
    private string _liveRouteTag = "";
    private string? _liveTransportTier;
    private string? _engineLabel;
    private string _telemetryLine = "";
    private string? _qualityLine;
    private KfrRdDisplay[] _displays = [];
    private uint _activeDisplayIndex;
    private KfrRdSessionCapabilities _capabilities = KfrRdSessionCapabilities.DefaultRustDesk;
    private RemoteCursorState _remoteCursor = new();
    private bool _mediaReady;
    private bool _reconnecting;
    private bool _remoteAllowsInput;
    private bool _isViewOnly;
    private bool _privacyEnabled;
    private bool _audioMuted;
    private bool _clipboardSyncEnabled = true;
    private bool _relativeMouseLocked;
    private bool _isFullscreen;
    private bool _capturePaused;
    private bool _windowMinimized;
    private volatile bool _inputPausedForStaleFrame;
    private long _lastVideoFrameTickMs;
    private long _lastPeerActivityTickMs;
    private long _lastLivenessCheckTickMs;
    private double _renderedFps;
    private double _renderMs;
    private int? _rxFps;
    private int? _decodeFps;
    private int _presetChangeSeq;
    private int _bitrateChangeSeq;
    private int _transportChangeSeq;
    private int _privacyChangeSeq;
    private int _muteChangeSeq;
    private readonly SemaphoreSlim _muteGate = new(1, 1);
    private int _displayChangeSeq;
    private bool _pollingStats;
    private volatile bool _dropUploading;
    private bool _starting;
    private bool _disconnectNotified;
    private bool _hdr10Active;
    private bool _packetLossWarning;
    private long _packetLossWarningUntilMs;
    private ulong _lastDroppedFrames;
    private double _lastActualBitrateMbps;
    private long? _lastPerfSampleMs;
    private Task _startTask = Task.CompletedTask;
    private Task _cleanupTask = Task.CompletedTask;
    private Task? _closing;

    private bool IsLocalPreview => _session.Device.Id == AppShellController.LocalSelfId;
    private bool MayControl => !IsLocalPreview && _target?.Mode != KfrRdSessionMode.ViewOnly;
    private bool AllowRemoteInput =>
        _mediaReady && !_reconnecting && _remoteAllowsInput && !_isViewOnly && !_inputPausedForStaleFrame;
    private string? RpcPeerId => _target?.PeerId is { Length: > 0 } id && !id.Contains(':') ? id : null;

    internal RemoteStreamSessionController(
        ActiveStreamSession session,
        AppShellController shell,
        DispatcherQueue dispatcher,
        Func<XamlRoot?> getDialogXamlRoot,
        Action activateMainWindow,
        Action<ISessionHandle> onClosed,
        Action<DeviceItem, KfrRdSessionMode> openTool,
        Func<bool>? hasOpenToolWindows = null)
    {
        _session = session;
        _shell = shell;
        _diagnostics = shell.Diagnostics;
        _dispatcher = dispatcher;
        _getDialogXamlRoot = getDialogXamlRoot;
        _activateMainWindow = activateMainWindow;
        _onClosed = onClosed;
        _openTool = openTool;
        _hasOpenToolWindows = hasOpenToolWindows;
        _target = session.RdTarget;
        _gamepad = new WindowsGamepadForwarder(shell.RustDesk);
        _isViewOnly = _target?.Mode == KfrRdSessionMode.ViewOnly;
        _displayRefreshHz = Math.Max(60, shell.GpuReport.PrimaryDisplay.RefreshHz);
        _activePreset = shell.StreamPreset;
        _activeTargetFps = shell.TargetFps <= 0 || _activePreset == "auto"
            ? AppShellController.PresetTargetFps("auto", _displayRefreshHz)
            : shell.TargetFps;

        _statsTimer.Tick += OnStatsTimerTick;
        _shell.KeyboardMappingChanged += OnKeyboardMappingChanged;
        if (!IsLocalPreview) _shell.RustDesk.EventReceived += OnRustDeskEvent;
        Start();
    }

    public void Activate() => _window?.ActivateWindow();

    public Task RequestCloseAsync() => _closing ??= CloseAsync();

    private void Start()
    {
        if (_starting || _disconnectNotified) return;
        _starting = true;
        _startTask = StartAsync();
    }

    private async Task StartAsync()
    {
        string? startupError = null;
        try
        {
            if (IsLocalPreview)
            {
                LaunchWin32Window(frames: null, input: null);
                if (_window is { } localWin)
                {
                    await localWin.SurfaceReady;
                    if (localWin.FailureMessage is { } fail && !_disconnectNotified)
                        startupError = fail;
                }
                return;
            }

            if (_target is not { } target) return;
            startupError = await StartRemoteAsync(target);
        }
        catch (Exception ex)
        {
            if (!_disconnectNotified)
            {
                _diagnostics.Log("ERROR", "connection", $"connect_failed type={ex.GetType().Name}");
                startupError = ex.Message;
            }
        }
        finally { _starting = false; }

        if (startupError is not null && !_disconnectNotified)
            _dispatcher.TryEnqueue(() => _ = ShowErrorDialogAsync(startupError));
    }

    private async Task<string?> StartRemoteAsync(KfrRdTarget target)
    {
        int attempt = ++_mediaAttempt;
        StopRemoteSession();
        await _cleanupTask;
        if (_disconnectNotified) return null;

        _remoteAllowsInput = true;
        _isViewOnly = target.Mode == KfrRdSessionMode.ViewOnly;
        _capabilities = KfrRdSessionCapabilities.DefaultRustDesk;
        _liveTransportTier = null;
        _liveRouteTag = "";
        _engineLabel = null;
        _telemetryLine = "";
        _qualityLine = null;
        _renderedFps = 0;
        _renderMs = 0;
        _rxFps = null;
        _decodeFps = null;
        _inputPausedForStaleFrame = false;
        Volatile.Write(ref _lastVideoFrameTickMs, 0);
        Volatile.Write(ref _lastPeerActivityTickMs, 0);
        _lastLivenessCheckTickMs = 0;
        _packetLossWarning = false;
        _lastDroppedFrames = 0;

        var frames = new RustDeskStreamFrames(error => _dispatcher.TryEnqueue(() =>
        {
            if (!_disconnectNotified && attempt == _mediaAttempt)
                _window?.ShowNotice($"画面更新异常：{error.Message}");
        }));

        // 重连或重试时直接复用现有 Win32 窗口，保留位置、尺寸与全屏状态。
        bool reusedWindow = _window is { } existingWin &&
            existingWin.NativeHwnd != IntPtr.Zero &&
            existingWin.ReattachFrames(frames, MayControl, _isViewOnly);
        if (!reusedWindow)
        {
            if (_window is { } previousWindow)
            {
                _window = null;
                previousWindow.Close();
                await previousWindow.Completion;
            }
            if (_disconnectNotified) { frames.Dispose(); return null; }

            LaunchWin32Window(frames, input: null);
            if (_window is { } win)
            {
                if (!await win.SurfaceReady)
                {
                    frames.Dispose();
                    return win.FailureMessage ?? "无法初始化原生远控窗口。";
                }
                _hdr10Active = win.IsHdr10Active;
                int? refreshHz = await Task.Run(() => IntelGpuDiagnostics.ReadWindowRefreshHz(win.NativeHwnd));
                if (refreshHz is > 1) _displayRefreshHz = refreshHz.Value;
                if (_activePreset == "auto" || _shell.TargetFps <= 0)
                    _activeTargetFps = AppShellController.PresetTargetFps("auto", _displayRefreshHz);
            }
        }
        else
        {
            _hdr10Active = _window?.IsHdr10Active ?? false;
            _windowMinimized = _window?.IsMinimized ?? false;
            _window?.SetOverlayState(null);
            PushHudState("正在重新连接远端设备…", isHealthy: false, wake: true);
        }
        if (_disconnectNotified) { frames.Dispose(); return null; }
        _windowMinimized = _window?.IsMinimized ?? false;

        var bridge = _shell.RustDesk;
        ulong handle = 0;
        int firstFrameGeneration = 0;
        int frameError = 0;
        try
        {
            handle = await Task.Run(() => bridge.Connect(target, (data, width, height, luid) =>
            {
                int generation = Volatile.Read(ref _renderGeneration);
                if (!frames.Present(data, width, height, luid)) return;
                Volatile.Write(ref _lastVideoFrameTickMs, Environment.TickCount64);
                bool recovered = Interlocked.Exchange(ref frameError, 0) != 0;
                if (_reconnecting || generation != Volatile.Read(ref _renderGeneration)) return;
                bool firstFrame = Interlocked.Exchange(ref firstFrameGeneration, generation) != generation;
                bool staleActive = _inputPausedForStaleFrame;
                if (!firstFrame && !recovered && !staleActive) return;
                _dispatcher.TryEnqueue(() =>
                {
                    if (_disconnectNotified || attempt != _mediaAttempt || _reconnecting ||
                        generation != Volatile.Read(ref _renderGeneration)) return;
                    bool clearedStale = _inputPausedForStaleFrame;
                    if (!firstFrame && !recovered && !clearedStale) return;
                    _inputPausedForStaleFrame = false;
                    _mediaReady = true;
                    _window?.SetOverlayState(null);
                    PushInputAvailability();
                    PushHudState("远端画面已连接", isHealthy: true, wake: true);
                });
            }, error =>
            {
                int generation = Volatile.Read(ref _renderGeneration);
                if (_reconnecting || Interlocked.Exchange(ref frameError, 1) != 0) return;
                _dispatcher.TryEnqueue(() =>
                {
                    if (_disconnectNotified || attempt != _mediaAttempt || _reconnecting ||
                        generation != Volatile.Read(ref _renderGeneration)) return;
                    _mediaReady = false;
                    PushInputAvailability();
                    _diagnostics.Log("ERROR", "connection", $"frame_error type={error.GetType().Name}");
                    _ = ShowErrorDialogAsync(error.Message);
                });
            }));
            if (_disconnectNotified) return null;

            _frames = frames;
            _rdSession = handle;
            _input = new RustDeskInput(bridge, handle, message => _dispatcher.TryEnqueue(() =>
            {
                if (_rdSession == handle) _window?.ShowNotice(message);
            }));
            _window?.SetRemoteInput(_input);

            try
            {
                _clipboard = new RemoteClipboardSync(_dispatcher, bridge, handle, msg => _window?.ShowNotice(msg));
                UpdateClipboardSync();
            }
            catch (COMException)
            {
                _window?.ShowNotice("无法监听系统剪贴板");
            }

            _statsTimer.Start();
            PushHudState("正在连接远端设备…", isHealthy: false, wake: true);
            return null;
        }
        finally
        {
            if (!ReferenceEquals(_frames, frames))
            {
                if (handle != 0) await Task.Run(() => bridge.Disconnect(handle));
                await Task.Run(frames.Dispose);
            }
        }
    }

    private void LaunchWin32Window(RustDeskStreamFrames? frames, IStreamInputSink? input)
    {
        if (_window is not null) return;
        var window = new DirectFlipStreamWindow();
        _window = window;
        window.Closed += () => _dispatcher.TryEnqueue(() =>
        {
            if (!ReferenceEquals(_window, window)) return;
            _window = null;
            if (!_disconnectNotified) _ = RequestCloseAsync();
        });

        var actions = new NativeHudActions(
            SelectDisplay: index => _dispatcher.TryEnqueue(() => SendDisplaySwitch(index)),
            SelectPreset: preset => _dispatcher.TryEnqueue(() => SelectPreset(preset)),
            SelectBitrate: mbps => _dispatcher.TryEnqueue(() => SelectBitrate(mbps)),
            SelectTransport: mode => _dispatcher.TryEnqueue(() => SelectTransport(mode)),
            TogglePrivacy: () => _dispatcher.TryEnqueue(TogglePrivacy),
            ToggleMute: () => _dispatcher.TryEnqueue(ToggleMute),
            ToggleClipboard: () => _dispatcher.TryEnqueue(ToggleClipboard),
            ToggleRelativeMouse: () => _window?.ToggleRelativeMouse(),
            ToggleViewOnly: () => _dispatcher.TryEnqueue(ToggleViewOnly),
            ToggleFullscreen: () => _window?.ToggleFullscreen(),
            ToggleHdr: () => _dispatcher.TryEnqueue(ToggleHdr),
            QuickDowngradeBitrate: () => _dispatcher.TryEnqueue(QuickDowngradeBitrate),
            SendKeyChord: chord => _dispatcher.TryEnqueue(() => SendSystemKeyChord(chord)),
            UpdateMapping: mapping => _dispatcher.TryEnqueue(() => _shell.SetKeyboardMapping(mapping)),
            OpenFileTransfer: () => _dispatcher.TryEnqueue(() => _openTool(_session.Device, KfrRdSessionMode.FileTransfer)),
            OpenTerminal: () => _dispatcher.TryEnqueue(() => _openTool(_session.Device, KfrRdSessionMode.Terminal)),
            Retry: () => _dispatcher.TryEnqueue(RetryConnection),
            Disconnect: () =>
            {
                if (_window is { } activeWin) activeWin.RequestUserClose();
                else _dispatcher.TryEnqueue(() => _ = RequestCloseAsync());
            },
            MenuOpenChanged: _ => { });

        window.Launch(
            BuildHudState(IsLocalPreview ? "本机预览运行中" : "正在连接远端设备…", isHealthy: IsLocalPreview),
            _activeTargetFps,
            _shell.GpuReport.AllowTearingDirectFlipReady,
            excludeFromCapture: IsLocalPreview,
            enableHdr10: !IsLocalPreview && _shell.Hdr10Enabled,
            _diagnostics,
            frames,
            input,
            () => _shell.KeyboardMapping,
            _session.Device.Platform,
            actions,
            paths => _dispatcher.TryEnqueue(() => _ = UploadDroppedFilesAsync(paths)),
            fs => _dispatcher.TryEnqueue(() => { _isFullscreen = fs; PushHudState(); }),
            rel => _dispatcher.TryEnqueue(() => { _relativeMouseLocked = rel; PushHudState(); }),
            paused => _dispatcher.TryEnqueue(() => { _capturePaused = paused; PushHudState(wake: true); }),
            confirmUserClose: ConfirmUserDisconnect,
            onCopyDiagnostic: payload => _dispatcher.TryEnqueue(() => CopyTextToClipboard(payload)),
            onMinimizedChanged: minimized => _dispatcher.TryEnqueue(() => OnWindowMinimizedChanged(minimized)));
    }

    private void OnRustDeskEvent(KfrRdEvent message)
    {
        if (message.Handle is not { } handle) return;
        ulong current = Volatile.Read(ref _rdSession);
        if (current != 0 && current != handle) return;

        _dispatcher.TryEnqueue(async () =>
        {
            if (_rdSession == 0 && _starting) await _startTask;
            if (_disconnectNotified || handle != _rdSession) return;
            switch (message.Type)
            {
                case "session_2fa_required":
                case "session_password_required":
                case "session_state" when message.State is "auth_required" or "two_factor_required":
                    _remoteAllowsInput = false;
                    PushInputAvailability();
                    if (_activeDialog is not null) _pendingChallenge = message;
                    else await PromptForAuthenticationAsync(message);
                    break;

                case "session_state" when message.State == "reconnecting":
                    _dropBatch?.ConnectionLost();
                    _reconnecting = true;
                    _mediaReady = false;
                    _inputPausedForStaleFrame = false;
                    Volatile.Write(ref _lastVideoFrameTickMs, 0);
                    PushInputAvailability();
                    string retryText = message.Attempt is { } attempt && message.MaxAttempts is { } max
                        ? $"正在重新连接（{attempt}/{max}）…"
                        : "正在重新连接…";
                    _window?.SetOverlayState(new StreamOverlayState("正在重新连接", retryText, IsError: false));
                    PushHudState(retryText, isHealthy: false, wake: true);
                    break;

                case "session_state" when message.State == "connected":
                    if (_reconnecting) Interlocked.Increment(ref _renderGeneration);
                    _reconnecting = false;
                    _remoteAllowsInput = true;
                    _inputPausedForStaleFrame = false;
                    long connectedNow = Environment.TickCount64;
                    Volatile.Write(ref _lastVideoFrameTickMs, connectedNow);
                    Volatile.Write(ref _lastPeerActivityTickMs, connectedNow);
                    _lastLivenessCheckTickMs = connectedNow;
                    _window?.SetOverlayState(null);
                    PushInputAvailability();
                    PushHudState(_mediaReady ? "远端画面已连接" : "已连接，等待画面…", isHealthy: _mediaReady);
                    _statsTimer.Start();
                    await SyncInitialProfileAsync(handle);
                    break;

                case "session_state" when message.State is "closed" or "disconnected" or "error" or "failed":
                    _dropBatch?.ConnectionLost();
                    _mediaAttempt++;
                    _mediaReady = false;
                    _reconnecting = false;
                    _remoteAllowsInput = false;
                    _inputPausedForStaleFrame = false;
                    Volatile.Write(ref _lastVideoFrameTickMs, 0);
                    Volatile.Write(ref _lastPeerActivityTickMs, 0);
                    _lastLivenessCheckTickMs = 0;
                    PushInputAvailability();
                    if (_activeDialog is { Tag: true } twoFaDialog)
                    {
                        _pendingChallenge = null;
                        _activeDialog = null;
                        twoFaDialog.Hide();
                    }
                    if (_activeDialog is not null && message.State == "error" &&
                        string.IsNullOrWhiteSpace(message.ErrorMessage) && string.IsNullOrWhiteSpace(message.ErrorCode))
                        break;
                    PushHudState("连接已断开", isHealthy: false, wake: true);
                    await ShowErrorDialogAsync(
                        message.ErrorMessage ?? message.Error ?? "远端会话已断开，请检查对方设备状态后重试。",
                        message.ErrorCode,
                        message.ErrorDetail,
                        message.DiagnosticReport);
                    break;

                case "route_changed" when message.RouteTag is { } route:
                    _liveRouteTag = route;
                    if (!string.IsNullOrWhiteSpace(message.TransportTier)) _liveTransportTier = message.TransportTier;
                    _engineLabel = KfrRdPreferredEngine.SessionLabel(message.Engine, message.EngineFallbackReason);
                    if (message.Capabilities is not null || !string.IsNullOrWhiteSpace(message.Engine))
                        ApplySessionCapabilities(KfrRdSessionCapabilities.Resolve(message.Capabilities, message.Engine));
                    PushHudState();
                    break;

                case "quality":
                    if (message.LastPeerActivityAgeMs is { } eventPeerAge)
                        RecordPeerActivity(eventPeerAge > (ulong)long.MaxValue ? long.MaxValue : (long)eventPeerAge);
                    else if ((message.Fps ?? 0) > 0 || (message.BitrateKbps ?? 0) > 0)
                        RecordPeerActivity();
                    if (message.DecodeFps is { } eventDecodeFps)
                        _decodeFps = eventDecodeFps > 0 ? eventDecodeFps : null;
                    if (!string.IsNullOrWhiteSpace(message.RouteTag)) _liveRouteTag = message.RouteTag;
                    if (!string.IsNullOrWhiteSpace(message.TransportTier)) _liveTransportTier = message.TransportTier;
                    _engineLabel = KfrRdPreferredEngine.SessionLabel(message.Engine, message.EngineFallbackReason);
                    if (message.Capabilities is not null || !string.IsNullOrWhiteSpace(message.Engine))
                        ApplySessionCapabilities(KfrRdSessionCapabilities.Resolve(message.Capabilities, message.Engine));
                    PushHudState();
                    break;

                case "displays" when message.Displays is { } displays && message.ActiveIndex is { } active:
                    RecordPeerActivity();
                    _displays = displays;
                    _activeDisplayIndex = active;
                    PushHudState();
                    break;

                case "cursor_visibility" when message.Visible is { } visible:
                    RecordPeerActivity();
                    UpdateRemoteCursor(_remoteCursor with { Visible = visible });
                    break;

                case "cursor":
                    RecordPeerActivity();
                    var cursor = _remoteCursor with { Visible = message.Visible ?? _remoteCursor.Visible };
                    if (message.Cursor is { } shape)
                        cursor = long.TryParse(shape, out long id)
                            ? cursor with { Bitmap = _cursorMetadataCache.FindBitmap(id) ?? cursor.Bitmap }
                            : cursor with { Shape = shape, Bitmap = null };
                    UpdateRemoteCursor(cursor);
                    break;

                case "cursor_shape" when message.CursorId is { } cursorId &&
                    message.CursorWidth is { } cw && message.CursorHeight is { } ch &&
                    message.ColorsBase64 is { } b64:
                    var bitmap = _cursorMetadataCache.FindBitmap(cursorId) ?? RemoteHardwareCursorCache.Decode(
                        cursorId, cw, ch, message.CursorHotX ?? 0, message.CursorHotY ?? 0, b64);
                    if (bitmap is not null)
                    {
                        _cursorMetadataCache.GetOrCreate(bitmap, 96);
                        UpdateRemoteCursor(_remoteCursor with { Bitmap = bitmap });
                    }
                    break;

                case "clipboard" when message.Text is { } text:
                    if (_clipboard is { } clip) await clip.ApplyRemoteTextAsync(text);
                    break;

                case "clipboard_image" when message.PngBase64 is { Length: > 0 } pngB64:
                    if (_clipboard is { } imageClip)
                    {
                        try
                        {
                            byte[] pngBytes = Convert.FromBase64String(pngB64.Trim());
                            if (pngBytes.Length > 0) await imageClip.ApplyRemoteImageAsync(pngBytes);
                        }
                        catch (FormatException)
                        {
                            _window?.ShowNotice("收到无效的图片剪贴板数据");
                        }
                    }
                    break;

                case "fs_job_progress":
                case "fs_override_confirm":
                    _dropBatch?.ApplyEvent(message);
                    break;

                case "gamepad_rumble" when message.ControllerNumber is { } controllerNumber &&
                    message.LowFreqMotor is { } lowMotor && message.HighFreqMotor is { } highMotor:
                    if (AllowRemoteInput && MayControl)
                        _gamepad.SetRumble(controllerNumber, lowMotor, highMotor);
                    break;
            }
        });
    }

    private void UpdateRemoteCursor(RemoteCursorState cursor)
    {
        if (_remoteCursor == cursor) return;
        _remoteCursor = cursor;
        _window?.SetRemoteCursor(cursor);
    }

    private void ApplySessionCapabilities(KfrRdSessionCapabilities next)
    {
        if (_capabilities == next) return;
        _capabilities = next;
        UpdateClipboardSync();
        UpdateGamepadForwarding();
    }

    private void RecordPeerActivity(long? ageMs = null)
    {
        long now = Environment.TickCount64;
        long observed;
        if (ageMs is { } age)
        {
            if (age < 0 || age > StaleFrameGuardThresholdMs) return;
            observed = Math.Max(1, now - age);
        }
        else
        {
            observed = now;
        }

        // 仅允许单调推进活跃时刻，防止周期轮询的陈旧快照反向覆盖或不断推迟 5 秒超时判定。
        long current = Volatile.Read(ref _lastPeerActivityTickMs);
        while (observed > current)
        {
            long prior = Interlocked.CompareExchange(ref _lastPeerActivityTickMs, observed, current);
            if (prior == current) break;
            current = prior;
        }

        if (_inputPausedForStaleFrame &&
            now - Volatile.Read(ref _lastPeerActivityTickMs) <= StaleFrameGuardThresholdMs)
        {
            _inputPausedForStaleFrame = false;
            PushInputAvailability();
            PushHudState(wake: true);
        }
    }

    private void OnWindowMinimizedChanged(bool minimized)
    {
        _windowMinimized = minimized;
        if (minimized)
        {
            _lastLivenessCheckTickMs = 0;
            if (_inputPausedForStaleFrame)
            {
                _inputPausedForStaleFrame = false;
                PushInputAvailability();
                PushHudState();
            }
            return;
        }

        // 从最小化恢复时重置活跃时间戳，避免刚恢复就误触发 5 秒保护。
        long now = Environment.TickCount64;
        Volatile.Write(ref _lastVideoFrameTickMs, now);
        Volatile.Write(ref _lastPeerActivityTickMs, now);
        _lastLivenessCheckTickMs = now;
        if (_inputPausedForStaleFrame)
        {
            _inputPausedForStaleFrame = false;
            PushInputAvailability();
            PushHudState(wake: true);
        }
    }

    private void EvaluateStaleFrameGuard()
    {
        if (IsLocalPreview || !_mediaReady || _reconnecting || _windowMinimized || (_window?.IsMinimized ?? false))
            return;
        long now = Environment.TickCount64;
        if (_lastLivenessCheckTickMs > 0 && now - _lastLivenessCheckTickMs > SleepJumpResetThresholdMs)
        {
            // 系统休眠唤醒或界面短暂停顿后重置活跃计时，避免误判远端失联。
            Volatile.Write(ref _lastPeerActivityTickMs, now);
            _lastLivenessCheckTickMs = now;
            return;
        }
        _lastLivenessCheckTickMs = now;

        long lastFrameTick = Volatile.Read(ref _lastVideoFrameTickMs);
        long lastActivityTick = Volatile.Read(ref _lastPeerActivityTickMs);
        long lastAliveTick = Math.Max(lastFrameTick, lastActivityTick);
        if (lastAliveTick <= 0) return;
        long elapsedMs = now - lastAliveTick;
        if (elapsedMs > StaleFrameGuardThresholdMs)
        {
            if (!_inputPausedForStaleFrame)
            {
                _inputPausedForStaleFrame = true;
                _window?.ReleaseAllHeldInputs();
                PushInputAvailability();
                PushHudState(wake: true);
            }
        }
        else if (_inputPausedForStaleFrame)
        {
            _inputPausedForStaleFrame = false;
            PushInputAvailability();
            PushHudState(wake: true);
        }
    }

    private async void OnStatsTimerTick(object? sender, object e)
    {
        ulong handle = _rdSession;
        if (handle == 0 || !_mediaReady || _reconnecting) return;

        EvaluateStaleFrameGuard();

        if (_pollingStats) return;
        _pollingStats = true;
        try
        {
            var stats = await Task.Run(() => _shell.RustDesk.GetStats(handle));
            if (_rdSession != handle || !_mediaReady || _reconnecting) return;
            if (!string.IsNullOrWhiteSpace(stats.RouteTag)) _liveRouteTag = stats.RouteTag;
            if (!string.IsNullOrWhiteSpace(stats.TransportTier)) _liveTransportTier = stats.TransportTier;
            _engineLabel = stats.EngineLabel ?? _engineLabel;
            ApplySessionCapabilities(stats.EffectiveCapabilities);
            if (stats.LastPeerActivityAgeMs is { } peerAge)
                RecordPeerActivity(peerAge > (ulong)long.MaxValue ? long.MaxValue : (long)peerAge);
            else if (stats.Fps > 0 || stats.BitrateKbps > 0)
                RecordPeerActivity();

            var (renderedFps, renderMs) = _window?.ReadRenderTelemetry() ?? (0, 0);
            _renderedFps = renderedFps;
            _renderMs = renderMs;
            double rxFps = stats.RxFps is int reportedRx and >= 0 ? reportedRx : stats.Fps;
            _rxFps = stats.RxFps is int validRx and >= 0 ? validRx : (int)Math.Round(Math.Max(0, stats.Fps));
            int? decodeFps = stats.DecodeFps is int reportedDecode && reportedDecode > 0 ? reportedDecode : null;
            _decodeFps = decodeFps;

            string bitrate = StreamFormatting.FormatBitrate(stats);
            string fpsLabel = renderedFps > 0
                ? (decodeFps is int dec
                    ? $"收帧 {rxFps:F0} / 解码 {dec} / 渲染 {renderedFps:F0} FPS"
                    : $"收帧 {rxFps:F0} / 渲染 {renderedFps:F0} FPS")
                : (decodeFps is int decOnly
                    ? $"收帧 {rxFps:F0} / 解码 {decOnly} FPS"
                    : $"{rxFps:F0} FPS");
            _telemetryLine = $"{fpsLabel} · {stats.RttMs:F0} ms · {bitrate}";
            string fec = stats.FecRecoveryRate is { } rate ? $" · FEC {rate * 100:F0}%" : "";
            string ceiling = stats.EffectiveCeilingMbps is > 0 ? $"（上限 {stats.EffectiveCeilingMbps} Mbps）" : "";
            _qualityLine = $"{stats.Codec} · {stats.Width}×{stats.Height} · {bitrate}{ceiling}{fec}";

            ulong dropped = stats.UdpVideoFramesDropped ?? 0;
            ulong deltaDropped = dropped >= _lastDroppedFrames ? dropped - _lastDroppedFrames : 0;
            _lastDroppedFrames = dropped;
            _lastActualBitrateMbps = stats.ActualBitrateMbps ?? (stats.BitrateKbps / 1000.0);
            long now = Environment.TickCount64;
            bool spike = deltaDropped >= 3 || (deltaDropped >= 1 && stats.FecRecoveryRate is > 0.0 and < 0.85);
            bool wakeForLoss = false;
            if (spike)
            {
                wakeForLoss = !_packetLossWarning;
                _packetLossWarning = true;
                _packetLossWarningUntilMs = now + 8000;
            }
            else if (_packetLossWarning && now >= _packetLossWarningUntilMs)
            {
                _packetLossWarning = false;
            }
            PushHudState(wake: wakeForLoss);

            if (_lastPerfSampleMs is not { } prev || now - prev >= 1000)
            {
                _lastPerfSampleMs = now;
                double sampleRenderFps = renderedFps > 0 ? renderedFps : rxFps;
                _ = Task.Run(() => _diagnostics.RecordPerfSample(sampleRenderFps, rxFps, renderMs, 0,
                    (int)stats.Width, (int)stats.Height, stats.Codec, "remote",
                    rttMs: stats.RttMs, bitrateKbps: stats.BitrateKbps));
            }
        }
        catch (KfrRdBridgeException)
        {
            _statsTimer.Stop();
        }
        finally { _pollingStats = false; }
    }

    private async Task SyncInitialProfileAsync(ulong handle)
    {
        try
        {
            var initialStats = await Task.Run(() => _shell.RustDesk.GetStats(handle));
            if (_rdSession != handle || _disconnectNotified) return;
            _engineLabel = initialStats.EngineLabel ?? _engineLabel;
            ApplySessionCapabilities(initialStats.EffectiveCapabilities);

            if (_capabilities.LiveFpsSwitch)
            {
                await ApplyPresetAsync(handle, _activePreset, _activeTargetFps);
                if (_rdSession != handle || _disconnectNotified) return;
                await _shell.RustDesk.SetPreferredCodecAsync(_shell.PreferredCodec, RpcPeerId, handle);
            }
            var bitrate = await _shell.RustDesk.GetStreamBitrateAsync();
            var transport = await _shell.RustDesk.GetTransportModeAsync();
            if (_rdSession == handle && !_disconnectNotified)
            {
                _activeBitrateMbps = bitrate.BitrateMbps;
                _activeTransportMode = transport.Mode;
                PushHudState();
            }
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && !_disconnectNotified) _window?.ShowNotice(error.Message);
        }
    }

    private async Task ApplyPresetAsync(ulong handle, string preset, int targetFps)
    {
        await _presetChange.WaitAsync();
        try
        {
            if (_rdSession != handle || _disconnectNotified || _activePreset != preset) return;
            string effective = AppShellController.ResolveEffectivePreset(preset, _displayRefreshHz);
            var result = await _shell.RustDesk.SetStreamPresetAsync(effective, RpcPeerId, handle);
            if (_rdSession != handle || _disconnectNotified || _activePreset != preset) return;
            if (!result.Ok) throw new KfrRdBridgeException("串流预设未设置。");
            if (result.TargetFps != targetFps)
                await Task.Run(() => _shell.RustDesk.SetFps(handle, (uint)targetFps));
        }
        finally { _presetChange.Release(); }
    }

    private async void SendDisplaySwitch(uint displayIndex)
    {
        ulong handle = _rdSession;
        if (handle == 0 || !_mediaReady) return;
        if (!_capabilities.LiveDisplaySwitch)
        {
            _window?.ShowNotice("当前串流模式不支持实时切换显示器。");
            return;
        }
        uint prevDisplay = _activeDisplayIndex;
        int seq = ++_displayChangeSeq;
        _activeDisplayIndex = displayIndex;
        PushHudState();
        try
        {
            await Task.Run(() => _shell.RustDesk.SwitchDisplay(handle, displayIndex));
            if (_rdSession != handle || seq != _displayChangeSeq) return;
            PushHudState();
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && seq == _displayChangeSeq)
            {
                _activeDisplayIndex = prevDisplay;
                PushHudState();
            }
            _window?.ShowNotice(error.Message);
        }
    }

    private async void SelectPreset(string preset)
    {
        int fps = AppShellController.PresetTargetFps(preset, _displayRefreshHz);
        string prevPreset = _activePreset;
        int prevTargetFps = _activeTargetFps;
        string prevShellPreset = _shell.StreamPreset;
        int prevShellTargetFps = _shell.TargetFps;
        int seq = ++_presetChangeSeq;

        _activePreset = preset;
        _activeTargetFps = fps;
        _shell.SetStreamPreference(preset, preset == "auto" ? 0 : fps);
        PushHudState();
        ulong handle = _rdSession;
        if (handle == 0 || !_mediaReady) return;

        bool liveSwitch = _capabilities.LiveFpsSwitch;
        try
        {
            if (liveSwitch)
            {
                await ApplyPresetAsync(handle, preset, fps);
            }
            else
            {
                string effective = AppShellController.ResolveEffectivePreset(preset, _displayRefreshHz);
                var result = await _shell.RustDesk.SetStreamPresetAsync(effective, RpcPeerId, sessionHandle: null);
                if (!result.Ok) throw new KfrRdBridgeException("串流预设未设置。");
                if (_rdSession == handle && seq == _presetChangeSeq)
                    _window?.ShowNotice("已保存帧率设置，将在重新连接后生效。");
            }
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && seq == _presetChangeSeq)
            {
                _activePreset = prevPreset;
                _activeTargetFps = prevTargetFps;
                _shell.SetStreamPreference(prevShellPreset, prevShellTargetFps);
                PushHudState();
            }
            _window?.ShowNotice(error.Message);
        }
    }

    private async void SelectBitrate(int mbps, string? noticeOnSuccess = null)
    {
        ulong handle = _rdSession;
        if (handle == 0 || !_mediaReady) return;
        int prevBitrate = _activeBitrateMbps;
        int seq = ++_bitrateChangeSeq;
        bool liveSwitch = _capabilities.LiveFpsSwitch && _capabilities.LiveBitrateSwitch;
        _activeBitrateMbps = mbps;
        PushHudState();
        try
        {
            var cur = await _shell.RustDesk.GetStreamBitrateAsync();
            var res = await _shell.RustDesk.SetStreamBitrateAsync(
                mbps, cur.Chroma444, RpcPeerId, liveSwitch ? handle : null);
            if (_rdSession != handle || seq != _bitrateChangeSeq) return;
            if (!res.Ok) throw new KfrRdBridgeException("串流码率未设置。");
            _activeBitrateMbps = res.BitrateMbps;
            PushHudState();
            if (!string.IsNullOrWhiteSpace(noticeOnSuccess))
                _window?.ShowNotice(noticeOnSuccess);
            else if (!liveSwitch)
                _window?.ShowNotice("已保存码率上限，将在重新连接后生效。");
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && seq == _bitrateChangeSeq)
            {
                _activeBitrateMbps = prevBitrate;
                PushHudState();
            }
            _window?.ShowNotice(error.Message);
        }
    }

    private async void SelectTransport(string mode)
    {
        ulong handle = _rdSession;
        if (handle == 0 || !_mediaReady) return;
        string prevMode = _activeTransportMode;
        int seq = ++_transportChangeSeq;
        bool liveSwitch = _capabilities.LiveTransportSwitch;
        _activeTransportMode = mode;
        PushHudState();
        try
        {
            var res = await _shell.RustDesk.SetTransportModeAsync(
                mode, RpcPeerId, sessionHandle: liveSwitch ? handle : null);
            if (_rdSession != handle || seq != _transportChangeSeq) return;
            if (!res.Ok) throw new KfrRdBridgeException("传输协议未切换。");
            _activeTransportMode = res.Mode;
            PushHudState();
            if (!liveSwitch)
                _window?.ShowNotice("已保存传输协议，下次重连生效");
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && seq == _transportChangeSeq)
            {
                _activeTransportMode = prevMode;
                PushHudState();
            }
            _window?.ShowNotice(error.Message);
        }
    }

    private async void TogglePrivacy()
    {
        ulong handle = _rdSession;
        if (handle == 0 || !_mediaReady) return;
        if (!_capabilities.LivePrivacyMode)
        {
            _window?.ShowNotice("当前串流模式不支持防窥隐私屏。");
            return;
        }
        bool prev = _privacyEnabled;
        bool next = !prev;
        int seq = ++_privacyChangeSeq;
        _privacyEnabled = next;
        PushHudState();
        try
        {
            await Task.Run(() => _shell.RustDesk.SetPrivacyMode(handle, next));
            if (_rdSession != handle || seq != _privacyChangeSeq) return;
            PushHudState();
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && seq == _privacyChangeSeq)
            {
                _privacyEnabled = prev;
                PushHudState();
            }
            _window?.ShowNotice(error.Message);
        }
    }

    private async void ToggleMute()
    {
        ulong handle = _rdSession;
        if (handle == 0 || !_mediaReady) return;
        bool prev = _audioMuted;
        bool next = !prev;
        int seq = ++_muteChangeSeq;
        _audioMuted = next;
        PushHudState();
        await _muteGate.WaitAsync();
        try
        {
            if (_disconnectNotified || _rdSession != handle || seq != _muteChangeSeq) return;
            await Task.Run(() => _shell.RustDesk.SetAudioMute(handle, next));
            if (_rdSession != handle || seq != _muteChangeSeq) return;
            PushHudState();
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && seq == _muteChangeSeq)
            {
                _audioMuted = prev;
                PushHudState();
            }
            _window?.ShowNotice(error.Message);
        }
        finally
        {
            _muteGate.Release();
        }
    }

    private void ToggleClipboard()
    {
        if (!_capabilities.Clipboard)
        {
            _window?.ShowNotice("当前串流模式不支持剪贴板同步。");
            return;
        }
        _clipboardSyncEnabled = !_clipboardSyncEnabled;
        UpdateClipboardSync();
        PushHudState();
    }

    private async void ToggleHdr()
    {
        if (_window is not { } win) return;
        bool desired = !_hdr10Active;
        _shell.Hdr10Enabled = desired;
        try
        {
            bool active = await Task.Run(() => win.SetHdr10Enabled(desired));
            _hdr10Active = active;
            PushHudState();
            _window?.ShowNotice(desired
                ? (active ? "已开启 HDR10 10-bit 色彩" : "当前显示器不支持 HDR10，已保持 8-bit 色彩")
                : "已切换为标准 8-bit 色彩");
        }
        catch (Exception ex)
        {
            _hdr10Active = win.IsHdr10Active;
            PushHudState();
            _window?.ShowNotice($"切换 HDR10 失败：{ex.Message}");
        }
    }

    private void QuickDowngradeBitrate()
    {
        int current = _activeBitrateMbps > 0
            ? _activeBitrateMbps
            : (int)Math.Ceiling(Math.Max(10, _lastActualBitrateMbps));
        int next = current switch
        {
            > 200 => 200,
            > 100 => 100,
            > 50 => 50,
            > 25 => 25,
            > 10 => 10,
            _ => 5,
        };
        _packetLossWarning = false;
        SelectBitrate(next, noticeOnSuccess: $"已降低码率上限至 {next} Mbps");
    }

    private void RetryConnection()
    {
        if (_disconnectNotified || _starting) return;
        _window?.SetOverlayState(null);
        Start();
    }

    private bool ConfirmUserDisconnect()
    {
        bool hasActiveWork = _dropUploading || (_hasOpenToolWindows?.Invoke() == true);
        if (!hasActiveWork) return true;
        IntPtr ownerHwnd = _window?.NativeHwnd ?? IntPtr.Zero;
        return MessageBoxW(ownerHwnd,
            "当前仍有打开的文件传输或远程终端窗口（或正在发送文件），确定要断开远程桌面连接吗？",
            "确认断开连接", MB_YESNO | MB_ICONQUESTION) == IDYES;
    }

    private static void CopyTextToClipboard(string text)
    {
        try
        {
            var pkg = new Windows.ApplicationModel.DataTransfer.DataPackage();
            pkg.SetText(text);
            Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(pkg);
        }
        catch (COMException error)
        {
            System.Diagnostics.Trace.TraceWarning($"无法复制诊断信息：{error.Message}");
        }
    }

    internal void SetViewOnly(bool viewOnly)
    {
        if (!MayControl || _isViewOnly == viewOnly) return;
        _isViewOnly = viewOnly;
        _window?.SetViewOnly(_isViewOnly);
        PushInputAvailability();
        PushHudState(wake: true);
    }

    private void ToggleViewOnly() => SetViewOnly(!_isViewOnly);

    private void SendSystemKeyChord(StreamKeyChord chord)
    {
        if (!AllowRemoteInput || _input is not { } input) return;
        switch (chord)
        {
            case StreamKeyChord.Sas:
                if (!_capabilities.Sas)
                {
                    _window?.ShowNotice("当前串流模式不支持发送 Ctrl + Alt + Del。");
                    return;
                }
                ulong handle = _rdSession;
                if (handle != 0)
                {
                    _ = Task.Run(() =>
                    {
                        try { _shell.RustDesk.SendSas(handle); }
                        catch (KfrRdBridgeException error)
                        {
                            _dispatcher.TryEnqueue(() =>
                            {
                                if (_rdSession == handle) _window?.ShowNotice(error.Message);
                            });
                        }
                    });
                }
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

    private async Task UploadDroppedFilesAsync(string[] paths)
    {
        if (_dropUploading || _rdSession == 0 || !AllowRemoteInput) return;
        ulong handle = _rdSession;
        var items = paths
            .Where(p => !string.IsNullOrWhiteSpace(p) && (File.Exists(p) || Directory.Exists(p)))
            .Select(p =>
            {
                string name = Path.GetFileName(p.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar));
                return new FileTransferBatch.Item(name, p, name);
            })
            .Where(item => !string.IsNullOrWhiteSpace(item.Name))
            .ToArray();
        if (items.Length == 0) return;

        _dropUploading = true;
        _window?.ShowNotice($"正在发送 {items.Length} 项文件…");
        var batch = _dropBatch = new FileTransferBatch(_shell.RustDesk, handle, () => { });
        string currentLabel = "";
        batch.JobEvent += ev =>
        {
            if (ev.Type == "fs_override_confirm" && ev.JobId is { } job && ev.FileNumber is { } num)
            {
                string label = currentLabel;
                IntPtr ownerHwnd = _window?.NativeHwnd ?? IntPtr.Zero;
                _ = Task.Run(async () =>
                {
                    bool overwrite = MessageBoxW(ownerHwnd,
                        $"远端已存在同名文件（{label}），是否覆盖？",
                        "文件传输冲突", MB_YESNO | MB_ICONQUESTION) == IDYES;
                    try { await batch.ConfirmOverwriteAsync(job, num, overwrite, upload: true); }
                    catch (KfrRdBridgeException error)
                    {
                        _dispatcher.TryEnqueue(() => _window?.ShowNotice(error.Message));
                    }
                });
                return;
            }
            if (ev.TotalSize is > 0)
            {
                double pct = Math.Clamp((ev.FinishedSize ?? 0) * 100.0 / ev.TotalSize.Value, 0, 100);
                _window?.ShowNotice($"{currentLabel} · {pct:0}%");
            }
        };
        try
        {
            await batch.RunAsync(items, upload: true, (item, index) =>
            {
                currentLabel = $"{index + 1}/{items.Length} {item.Name}";
                _window?.ShowNotice($"发送中：{currentLabel}");
            });
            _window?.ShowNotice($"已发送 {items.Length} 项到远端");
        }
        catch (Exception ex) { _window?.ShowNotice($"文件发送失败：{ex.Message}"); }
        finally
        {
            _dropUploading = false;
            _dropBatch = null;
        }
    }

    private async Task PromptForAuthenticationAsync(KfrRdEvent challenge)
    {
        if (_getDialogXamlRoot() is not { } xamlRoot) { await RequestCloseAsync(); return; }
        _activateMainWindow();
        bool twoFactor = challenge.Type == "session_2fa_required" || challenge.State == "two_factor_required";
        var secret = new PasswordBox
        {
            Header = twoFactor ? "6 位数字验证码" : "设备密码",
            MaxLength = twoFactor ? 6 : 1024,
        };
        var trust = new CheckBox { Content = "信任此设备" };
        var body = new StackPanel { Spacing = 8 };
        if (!string.IsNullOrWhiteSpace(challenge.Prompt)) body.Children.Add(UiFactory.Caption(challenge.Prompt));
        else if (challenge.IsRetry == true) body.Children.Add(UiFactory.Caption("密码验证失败，请重新输入。"));
        body.Children.Add(secret);
        if (twoFactor && challenge.CanRemember != false) body.Children.Add(trust);
        var feedback = UiFactory.Caption("");
        body.Children.Add(feedback);

        var dialog = new ContentDialog
        {
            XamlRoot = xamlRoot,
            Title = $"{_session.Device.DisplayName} · {(twoFactor ? "双重验证" : "输入远端密码")}",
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
            catch (KfrRdBridgeException error) { args.Cancel = true; feedback.Text = error.Message; }
            finally { deferral.Complete(); }
        };

        _activeDialog = dialog;
        ContentDialogResult result;
        bool stillCurrent;
        try
        {
            result = await dialog.ShowAsync();
            stillCurrent = ReferenceEquals(_activeDialog, dialog);
        }
        catch (COMException error)
        {
            System.Diagnostics.Trace.TraceWarning($"无法弹出验证对话框：{error.Message}");
            secret.Password = "";
            return;
        }
        finally
        {
            if (ReferenceEquals(_activeDialog, dialog)) _activeDialog = null;
        }
        if (!stillCurrent || _disconnectNotified || handle != _rdSession) { secret.Password = ""; return; }
        if (result != ContentDialogResult.Primary) { secret.Password = ""; await RequestCloseAsync(); return; }
        if (!twoFactor && _target is { } target)
        {
            _target = target with { Password = secret.Password };
            _pendingChallenge = null;
            Start();
        }
        else if (_pendingChallenge is { } pending)
        {
            _pendingChallenge = null;
            await PromptForAuthenticationAsync(pending);
        }
        else
        {
            _remoteAllowsInput = true;
            PushInputAvailability();
            _window?.ActivateWindow();
        }
        secret.Password = "";
    }

    private async Task ShowErrorDialogAsync(
        string message, string? errorCode = null, string? errorDetail = null, string? diagnosticReport = null)
    {
        if (_disconnectNotified) return;
        string? payload = !string.IsNullOrWhiteSpace(diagnosticReport)
            ? diagnosticReport
            : (!string.IsNullOrWhiteSpace(errorDetail)
                ? $"Error Code: {errorCode ?? "KFR-CONN-1000"}\nSummary: {message}\nDetail: {errorDetail}"
                : null);

        // 远控窗口仍然存在时，直接在窗口内展示内联错误浮层，避免把焦点切回主窗口。
        if (_window is { } win && win.NativeHwnd != IntPtr.Zero)
        {
            win.SetOverlayState(new StreamOverlayState(
                $"{_session.Device.DisplayName} · 连接中断",
                message,
                errorCode,
                payload,
                IsError: true));
            PushHudState("连接已断开", isHealthy: false, wake: true);
            return;
        }

        if (_activeDialog is not null || _getDialogXamlRoot() is not { } xamlRoot) return;
        _activateMainWindow();

        var body = new StackPanel { Spacing = 8 };
        if (!string.IsNullOrWhiteSpace(errorCode)) body.Children.Add(UiFactory.Caption($"错误码：{errorCode}"));
        body.Children.Add(new TextBlock { Text = message, TextWrapping = TextWrapping.Wrap });
        if (!string.IsNullOrWhiteSpace(payload))
            body.Children.Add(UiFactory.SecondaryButton("复制诊断信息", (_, _) => CopyTextToClipboard(payload)));

        var dialog = new ContentDialog
        {
            XamlRoot = xamlRoot,
            Title = $"{_session.Device.DisplayName} · 连接中断",
            Content = body,
            PrimaryButtonText = "重试连接",
            CloseButtonText = "关闭",
        };
        _activeDialog = dialog;
        ContentDialogResult res;
        try { res = await dialog.ShowAsync(); }
        catch (COMException error)
        {
            System.Diagnostics.Trace.TraceWarning($"无法弹出连接错误对话框：{error.Message}");
            return;
        }
        finally { if (ReferenceEquals(_activeDialog, dialog)) _activeDialog = null; }
        if (_disconnectNotified) return;
        if (res == ContentDialogResult.Primary) Start();
        else await RequestCloseAsync();
    }

    private void OnKeyboardMappingChanged(KeyboardMapping mapping)
    {
        _window?.SetKeyboardMapping(mapping);
        PushHudState();
    }

    private void PushInputAvailability()
    {
        _window?.SetRemoteInputEnabled(AllowRemoteInput);
        UpdateClipboardSync();
        UpdateGamepadForwarding();
    }

    private void UpdateGamepadForwarding()
    {
        ulong handle = _rdSession;
        if (AllowRemoteInput && MayControl && _capabilities.Gamepad && handle != 0)
            _gamepad.Start(handle);
        else
            _gamepad.Stop();
    }

    private void UpdateClipboardSync() =>
        _clipboard?.SetEnabled(AllowRemoteInput && _clipboardSyncEnabled && _capabilities.Clipboard);

    private void PushHudState(string? status = null, bool? isHealthy = null, bool wake = false) =>
        _window?.UpdateHud(BuildHudState(status, isHealthy), wake);

    private NativeHudState BuildHudState(string? status = null, bool? isHealthy = null) => new(
        DeviceName: _session.Device.DisplayName,
        StatusText: status ?? (_mediaReady ? "远端画面已连接" : "正在连接远端设备…"),
        IsHealthy: isHealthy ?? (_mediaReady || IsLocalPreview),
        RouteLabel: IsLocalPreview ? "本机预览" : StreamFormatting.TransportLabel(_liveTransportTier ?? _liveRouteTag),
        EngineLabel: _engineLabel,
        TelemetryLine: _telemetryLine,
        QualityLine: _qualityLine,
        Displays: _displays,
        ActiveDisplayIndex: _activeDisplayIndex,
        ActivePreset: _activePreset,
        TargetFps: _activeTargetFps,
        BitrateMbps: _activeBitrateMbps,
        TransportMode: _activeTransportMode,
        IsLocalPreview: IsLocalPreview,
        MayControl: MayControl,
        IsViewOnly: _isViewOnly,
        PrivacyActive: _privacyEnabled,
        Muted: _audioMuted,
        ClipboardSync: _clipboardSyncEnabled,
        RelativeMouseLocked: _relativeMouseLocked,
        IsFullscreen: _isFullscreen,
        CapturePaused: _capturePaused,
        KeyboardMapping: _shell.KeyboardMapping,
        PacketLossWarning: _packetLossWarning,
        PacketLossHint: _packetLossWarning ? "丢帧·降码率" : null,
        Hdr10Active: _hdr10Active,
        Capabilities: _capabilities,
        StaleFrameWarning: _inputPausedForStaleFrame,
        RenderedFps: _renderedFps,
        RenderLatencyMs: _renderMs,
        RxFps: _rxFps,
        DecodeFps: _decodeFps);

    private void StopRemoteSession()
    {
        _statsTimer.Stop();
        _mediaReady = false;
        _reconnecting = false;
        _inputPausedForStaleFrame = false;
        Volatile.Write(ref _lastVideoFrameTickMs, 0);
        Volatile.Write(ref _lastPeerActivityTickMs, 0);
        _lastLivenessCheckTickMs = 0;
        _lastPerfSampleMs = null;
        Task gamepadStop = _gamepad.StopAsync();
        _clipboard?.Dispose();
        _clipboard = null;
        _dropBatch?.ConnectionLost();
        _dropBatch = null;
        ulong handle = _rdSession;
        if (handle == 0) return;
        var input = _input;
        var frames = _frames;
        input?.DiscardPendingActions();
        _window?.SetRemoteInput(null);
        _window?.SetRemoteInputEnabled(false);
        _rdSession = 0;
        _input = null;
        _frames = null;
        _cleanupTask = Task.Run(async () =>
        {
            _diagnostics.Log("INFO", "connection", "disconnect_requested");
            try
            {
                await gamepadStop;
                if (input is not null) await input.StopAsync();
            }
            finally
            {
                try { _shell.RustDesk.Disconnect(handle); }
                finally { frames?.Dispose(); }
            }
        });
    }

    private async Task CloseAsync()
    {
        if (_disconnectNotified) return;
        _disconnectNotified = true;
        _statsTimer.Stop();
        _shell.KeyboardMappingChanged -= OnKeyboardMappingChanged;
        if (!IsLocalPreview) _shell.RustDesk.EventReceived -= OnRustDeskEvent;
        _activeDialog?.Hide();

        var win = _window;
        _window = null;
        win?.Close();
        StopRemoteSession();
        try { await Task.WhenAll(_startTask, _cleanupTask, win?.Completion ?? Task.CompletedTask); }
        catch (Exception ex) { System.Diagnostics.Trace.TraceError(ex.Message); }
        _gamepad.Dispose();
        _cursorMetadataCache.Dispose();
        _onClosed(this);
    }
}
