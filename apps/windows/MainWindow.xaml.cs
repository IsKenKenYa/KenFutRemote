// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// WinUI 3 主窗口导航容器与会话生命周期壳。

using System.Collections.Concurrent;
using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.NativeStream;
using KenFutRemote.WinUI.Views;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics;

namespace KenFutRemote.WinUI;

public sealed partial class MainWindow : Window
{
    private enum RouteKind { DeviceDetail, AllDevices, DirectDevices, RemoteAssist, Settings }

    private readonly Dictionary<uint, KfrRdEvent> _incomingConnected = [];
    private readonly Dictionary<uint, ContentDialog> _pendingRequestDialogs = [];
    private readonly HashSet<uint> _remoteClosedRequests = [];
    private readonly HashSet<ISessionHandle> _sessions = [];
    private readonly ConcurrentDictionary<ISessionHandle, string> _openToolDeviceIds = new();

    private readonly AppShellController _ctrl;
    private readonly WindowsSystemTray _tray;
    private readonly IncomingPrivacyCurtain _privacyCurtain = new();
    private bool _closed;
    private bool _allowClose;
    private bool _exitRequested;
    private RouteKind _route = RouteKind.DeviceDetail;
    private string _selectedDeviceId = AppShellController.LocalSelfId;
    private int _settingsTab;
    private string _allDevicesSearchQuery = "";
    private Action<IEnumerable<DeviceItem>>? _updateAllDevices;
    private Action<IEnumerable<DeviceItem>>? _updateDirectDevices;
    private Action<KfrRdLocalIdentity>? _updateAssistIdentity;
    private bool _incomingPrivacyRequested;
    private bool _ownedExpanded = true, _assistExpanded = true;
    private readonly Dictionary<string, (ActiveStreamSession Session, RemoteStreamSessionController Controller)> _streamSessions = new(StringComparer.Ordinal);

    internal MainWindow(AppShellController controller)
    {
        _ctrl = controller;
        InitializeComponent();
        ConfigureWindowChrome();
        ShellRoot.RequestedTheme = _ctrl.AppTheme;
        UiFactory.ActiveTheme = _ctrl.AppTheme == ElementTheme.Default ? ShellRoot.ActualTheme : _ctrl.AppTheme;
        if (_ctrl.StartupPreferenceError is { } preferenceError) ShowPreferenceError(preferenceError);
        _tray = new WindowsSystemTray(
            onShow: () => DispatcherQueue.TryEnqueue(() =>
            {
                AppWindow.Show();
                Activate();
            }),
            onExit: () => DispatcherQueue.TryEnqueue(() =>
            {
                _exitRequested = true;
                Close();
            }),
            onPowerChanged: _ctrl.RefreshSleepPrevention,
            getQuickConnectDevices: GetTrayQuickConnectDevices,
            onQuickConnect: deviceId => DispatcherQueue.TryEnqueue(() => QuickConnectFromTray(deviceId)));
        RefreshAll();
        RebuildOnboardingBanner();
        _ctrl.RustDesk.EventReceived += OnRustDeskEvent;
        _ctrl.ThemeChanged += ApplyRequestedTheme;
        _ctrl.PreferenceSaveFailed += OnPreferenceSaveFailed;
        _ctrl.IncomingPrivacyPreferenceChanged += UpdateIncomingPrivacy;
        ShellRoot.Loaded += async (_, _) =>
        {
            _ = _ctrl.CheckForUpdatesIfDueAsync();
            await RefreshServerStateAsync(showPeerError: true);
        };
        AppWindow.Closing += async (_, args) =>
        {
            if (_allowClose) return;
            if (!_exitRequested && _tray.IsIconAdded)
            {
                args.Cancel = true;
                AppWindow.Hide();
                return;
            }
            args.Cancel = true;
            if (_closed) return;
            _closed = true;
            _privacyCurtain.Dispose();
            _tray.Dispose();
            _ctrl.RustDesk.EventReceived -= OnRustDeskEvent;
            _ctrl.ThemeChanged -= ApplyRequestedTheme;
            _ctrl.PreferenceSaveFailed -= OnPreferenceSaveFailed;
            _ctrl.IncomingPrivacyPreferenceChanged -= UpdateIncomingPrivacy;
            _streamSessions.Clear();
            var windows = _sessions.ToArray();
            try
            {
                await Task.WhenAll(windows.Select(window => window.RequestCloseAsync()));
                await _ctrl.CloseAsync();
            }
            finally { _allowClose = true; Close(); }
        };
    }

    private void ConfigureWindowChrome()
    {
        ExtendsContentIntoTitleBar = true;
        AppWindow.Resize(new SizeInt32(1140, 720));
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico"));
        BrandLogoImage.Source = new SvgImageSource(new Uri("ms-appx:///Assets/logo.svg"));
        var nonClient = InputNonClientPointerSource.GetForWindowId(AppWindow.Id);
        var headerPadding = HeaderBar.Padding;
        void UpdateDragRegions()
        {
            if (ShellRoot.XamlRoot is not { } root) return;
            double scale = root.RasterizationScale;
            var client = AppWindow.ClientSize;
            var titleBar = AppWindow.TitleBar;
            int leftInset = Math.Min(titleBar.LeftInset, client.Width);
            int rightEdge = Math.Max(leftInset, client.Width - titleBar.RightInset);
            double rightPadding = Math.Max(headerPadding.Right, titleBar.RightInset / scale);
            if (HeaderBar.Padding.Right != rightPadding)
                HeaderBar.Padding = new Thickness(headerPadding.Left, headerPadding.Top, rightPadding, headerPadding.Bottom);

            RectInt32 Bounds(FrameworkElement element)
            {
                var rect = element.TransformToVisual(ShellRoot).TransformBounds(
                    new Windows.Foundation.Rect(0, 0, element.ActualWidth, element.ActualHeight));
                // 向内取整，避免在非整数 DPI 下覆盖相邻控件。
                int left = Math.Clamp((int)Math.Ceiling(rect.Left * scale), leftInset, rightEdge);
                int top = Math.Clamp((int)Math.Ceiling(rect.Top * scale), 0, client.Height);
                int right = Math.Clamp((int)Math.Floor(rect.Right * scale), left, rightEdge);
                int bottom = Math.Clamp((int)Math.Floor(rect.Bottom * scale), top, client.Height);
                return new RectInt32(left, top, right - left, bottom - top);
            }
            nonClient.SetRegionRects(NonClientRegionKind.Caption,
                new[] { Bounds(BrandTitleBar), Bounds(HeaderDragSpacer) }.Where(rect => rect.Width > 0 && rect.Height > 0).ToArray());
        }
        BrandTitleBar.SizeChanged += (_, _) => UpdateDragRegions();
        HeaderDragSpacer.SizeChanged += (_, _) => UpdateDragRegions();
        HeaderLeftHost.SizeChanged += (_, _) => UpdateDragRegions();
        ShellRoot.Loaded += (_, _) =>
        {
            ShellRoot.XamlRoot.Changed += (_, _) => UpdateDragRegions();
            UpdateDragRegions();
        };
        UiFactory.ActiveTheme = ShellRoot.ActualTheme;
        ShellRoot.ActualThemeChanged += (_, _) =>
        {
            UiFactory.ActiveTheme = ShellRoot.ActualTheme;
            ApplyTitleBarTheme();
            RebuildSidebar();
            RenderStage();
            RebuildOnboardingBanner();
            RebuildIncomingBanner();
        };
        ApplyTitleBarTheme();
    }

    private void ApplyRequestedTheme(ElementTheme theme)
    {
        if (_closed) return;
        ShellRoot.RequestedTheme = theme;
        UiFactory.ActiveTheme = theme == ElementTheme.Default ? ShellRoot.ActualTheme : theme;
        ApplyTitleBarTheme();
        RebuildSidebar();
        RenderStage();
        RebuildOnboardingBanner();
        RebuildIncomingBanner();
    }

    private void ApplyTitleBarTheme()
    {
        if (AppWindow.TitleBar is { } tb)
        {
            tb.ButtonBackgroundColor = tb.ButtonInactiveBackgroundColor = Windows.UI.Color.FromArgb(0, 0, 0, 0);
            tb.ButtonForegroundColor = UiFactory.SubtleText.Color;
        }
    }

    private void RefreshAll()
    {
        if (_closed) return;
        RebuildSidebar();
        RenderStage();
    }

    private void RebuildSidebar()
    {
        SidebarHostStatusHost.Children.Clear();
        if (_streamSessions.Count > 0)
        {
            var sessionsStack = new StackPanel { Spacing = 4 };
            foreach (var (session, controller) in _streamSessions.Values)
            {
                var targetController = controller;
                sessionsStack.Children.Add(SidebarRenderer.BuildSessionCard(
                    session.Device, () => targetController.Activate()));
            }
            SidebarHostStatusHost.Children.Add(sessionsStack);
        }

        OwnedDevicesPanel.Children.Clear();
        if (_ownedExpanded)
        {
            var local = _ctrl.LocalDeviceItem;
            OwnedDevicesPanel.Children.Add(SidebarRenderer.DeviceButton(local,
                _route == RouteKind.DeviceDetail && _selectedDeviceId == local.Id, null, () => SelectDevice(local.Id)));
            foreach (var peer in _ctrl.RustDeskPeers)
                OwnedDevicesPanel.Children.Add(SidebarRenderer.DeviceButton(peer,
                    _route == RouteKind.DeviceDetail && _selectedDeviceId == peer.Id, peer.IsOnline, () => SelectDevice(peer.Id)));
            OwnedDevicesPanel.Children.Add(SidebarRenderer.NavButton("全部设备", "\uF0E2", _route == RouteKind.AllDevices, null,
                () => Navigate(RouteKind.AllDevices)));
            OwnedDevicesPanel.Children.Add(SidebarRenderer.NavButton("添加直连设备", "\uE710", _route == RouteKind.DirectDevices, null,
                () => Navigate(RouteKind.DirectDevices)));
        }

        AssistPanel.Children.Clear();
        if (_assistExpanded)
        {
            AssistPanel.Children.Add(SidebarRenderer.NavButton("开始协助", "\uE8AB", _route == RouteKind.RemoteAssist, null,
                () => Navigate(RouteKind.RemoteAssist)));
        }

        SidebarFooterHost.Children.Clear();
        SidebarFooterHost.Children.Add(SidebarRenderer.NavButton("设置", "\uE713", _route == RouteKind.Settings, null,
            () => Navigate(RouteKind.Settings)));
    }

    private void RenderStage()
    {
        _updateAllDevices = null;
        _updateDirectDevices = null;
        _updateAssistIdentity = null;
        HeaderLeftHost.Children.Clear();
        MainStageHost.Children.Clear();
        switch (_route)
        {
            case RouteKind.DeviceDetail:
                var device = _ctrl.RustDeskPeers.FirstOrDefault(item => item.Id == _selectedDeviceId) ?? _ctrl.LocalDeviceItem;
                bool local = device.Id == AppShellController.LocalSelfId;
                ActiveStreamSession? openSession = _streamSessions.TryGetValue(device.Id, out var sessionEntry)
                    ? sessionEntry.Session
                    : null;
                HeaderLeftHost.Children.Add(KfrIcons.PlatformBadge(device.Platform, 28));
                HeaderLeftHost.Children.Add(DeviceStageView.BuildTitle(device, 16));
                MainStageHost.Children.Add(DeviceStageView.BuildDetail(
                    device, openSession, local,
                    (item, mode) => _ = ConnectDeviceAsync(item, mode),
                    () => FocusDeviceSession(device.Id),
                    () => DisconnectDeviceSession(device.Id),
                    item => _ = RemoveRustDeskPeerAsync(item),
                    item => _ = ChangeRustDeskPeerAsync("set_peer_favorite",
                        new { id = item.Id, favorite = !item.IsFavorite }),
                    item => _ = EditRustDeskAliasAsync(item),
                    wakeOnLanMac: local ? null : _ctrl.GetWakeOnLanMac(device.Id),
                    onWakeOnLan: local ? null : item => _ = SendWakeOnLanAsync(item)));
                break;
            case RouteKind.AllDevices:
                HeaderLeftHost.Children.Add(UiFactory.Title("全部设备", 16));
                MainStageHost.Children.Add(DeviceStageView.BuildAllDevices(
                    _ctrl.RustDeskPeers.Prepend(_ctrl.LocalDeviceItem), SelectDevice,
                    (item, mode) => _ = ConnectDeviceAsync(item, mode),
                    _allDevicesSearchQuery, query => _allDevicesSearchQuery = query, out _updateAllDevices,
                    isSessionOpen: IsDeviceSessionOpen,
                    onEditAddressBook: item => _ = EditRustDeskAliasAsync(item),
                    onWakeOnLan: item => _ = SendWakeOnLanAsync(item)));
                break;
            case RouteKind.DirectDevices:
                HeaderLeftHost.Children.Add(UiFactory.Title("直连设备", 16));
                MainStageHost.Children.Add(DirectDevicesView.Build(
                    _ctrl.RustDeskPeers,
                    (target, password, alias, platform, viewOnly) =>
                    {
                        var existing = _ctrl.RustDeskPeers.FirstOrDefault(item => item.Id == target);
                        var peer = existing is not null
                            ? new DeviceItem
                            {
                                Id = existing.Id,
                                DisplayName = string.IsNullOrWhiteSpace(alias) ? existing.DisplayName : alias,
                                Platform = platform,
                                IsOnline = existing.IsOnline,
                                IsFavorite = existing.IsFavorite,
                                Alias = string.IsNullOrWhiteSpace(alias) ? existing.Alias : alias,
                                FormattedId = existing.FormattedId,
                            }
                            : new DeviceItem
                            {
                                Id = target,
                                DisplayName = string.IsNullOrWhiteSpace(alias) ? target : alias,
                                Platform = platform,
                            };
                        OpenSession(_ctrl.CreateSession(peer, password,
                            viewOnly ? KfrRdSessionMode.ViewOnly : KfrRdSessionMode.Control));
                        if (!string.IsNullOrWhiteSpace(alias) && !target.Contains(':'))
                            _ = ChangeRustDeskPeerAsync("set_peer_alias", new { id = target, alias });
                    },
                    item => _ = ConnectDeviceAsync(item, KfrRdSessionMode.Control),
                    item => _ = RemoveRustDeskPeerAsync(item),
                    () => RefreshRustDeskPeersAsync(showError: true),
                    out _updateDirectDevices,
                    getWakeOnLanMac: _ctrl.GetWakeOnLanMac,
                    onEditDevice: item => _ = EditRustDeskAliasAsync(item),
                    onWakeOnLan: item => _ = SendWakeOnLanAsync(item)));
                break;
            case RouteKind.RemoteAssist:
                HeaderLeftHost.Children.Add(UiFactory.Title("远程协助", 16));
                MainStageHost.Children.Add(RemoteAssistView.BuildRustDesk(_ctrl.RustDesk, (id, password, platform, viewOnly) =>
                {
                    var existing = _ctrl.RustDeskPeers.FirstOrDefault(item => item.Id == id);
                    var peer = existing is not null && platform is null
                        ? existing
                        : new DeviceItem
                        {
                            Id = id,
                            DisplayName = existing?.DisplayName ?? id,
                            Platform = platform ?? existing?.Platform ?? DevicePlatform.Windows,
                            IsOnline = existing?.IsOnline ?? false,
                            IsFavorite = existing?.IsFavorite ?? false,
                            Alias = existing?.Alias,
                            FormattedId = existing?.FormattedId,
                        };
                    OpenSession(_ctrl.CreateSession(peer, password,
                        viewOnly ? KfrRdSessionMode.ViewOnly : KfrRdSessionMode.Control));
                }, out _updateAssistIdentity));
                break;
            case RouteKind.Settings:
                HeaderLeftHost.Children.Add(UiFactory.Title("设置", 16));
                MainStageHost.Children.Add(SettingsView.Build(_settingsTab, _ctrl,
                    tab => _settingsTab = tab,
                    () => _ = RefreshServerStateAsync(showPeerError: true)));
                break;
        }
    }

    private bool IsDeviceSessionOpen(string deviceId) => _streamSessions.ContainsKey(deviceId);

    private IReadOnlyList<TrayQuickConnectDevice> GetTrayQuickConnectDevices() =>
        _ctrl.RustDeskPeers
            .Where(item => item.IsOnline || item.IsFavorite)
            .OrderByDescending(item => item.IsOnline)
            .ThenByDescending(item => item.IsFavorite)
            .ThenBy(item => item.DisplayName, StringComparer.CurrentCultureIgnoreCase)
            .Take(6)
            .Select(item => new TrayQuickConnectDevice(item.Id, item.DisplayName))
            .ToArray();

    private void QuickConnectFromTray(string deviceId)
    {
        if (_closed) return;
        var device = _ctrl.RustDeskPeers.FirstOrDefault(item => item.Id == deviceId);
        if (device is null) return;
        if (_streamSessions.TryGetValue(device.Id, out var existing))
        {
            existing.Controller.Activate();
            return;
        }
        OpenSession(_ctrl.CreateSession(device, "", KfrRdSessionMode.Control));
    }

    private async Task ConnectDeviceAsync(DeviceItem device, KfrRdSessionMode mode)
    {
        if (device.Id == AppShellController.LocalSelfId)
        {
            if (_streamSessions.TryGetValue(device.Id, out var localEntry)) localEntry.Controller.Activate();
            else OpenSession(_ctrl.CreateLocalPreview());
            return;
        }
        if (mode is KfrRdSessionMode.Control or KfrRdSessionMode.ViewOnly &&
            _streamSessions.TryGetValue(device.Id, out var existing) &&
            existing.Session.RdTarget is { } target &&
            (mode == KfrRdSessionMode.ViewOnly || (mode == KfrRdSessionMode.Control && target.Mode == KfrRdSessionMode.Control)))
        {
            existing.Controller.SetViewOnly(mode == KfrRdSessionMode.ViewOnly);
            existing.Controller.Activate();
            return;
        }
        if (!string.IsNullOrWhiteSpace(_ctrl.RustDesk.AccountName))
        {
            OpenSession(_ctrl.CreateSession(device, "", mode));
            return;
        }
        if (ShellRoot.XamlRoot is not { } xamlRoot) return;
        var password = new PasswordBox { Header = "设备密码" };
        var dialog = new ContentDialog
        {
            XamlRoot = xamlRoot, Title = device.DisplayName, Content = password,
            PrimaryButtonText = "连接", CloseButtonText = "取消",
            DefaultButton = ContentDialogButton.Primary,
        };
        if (await dialog.ShowAsync() == ContentDialogResult.Primary)
            OpenSession(_ctrl.CreateSession(device, password.Password, mode));
    }

    private void OpenSession(ActiveStreamSession session)
    {
        if (_closed) return;
        bool tool = session.RdTarget?.Mode is KfrRdSessionMode.FileTransfer or KfrRdSessionMode.Terminal;
        if (tool)
        {
            var window = new StreamSessionWindow(session, _ctrl, OnSessionClosed);
            _sessions.Add(window);
            _openToolDeviceIds[window] = session.Device.Id;
            UpdateSleepPrevention();
            window.Activate();
            return;
        }

        string deviceId = session.Device.Id;
        // 若同一设备已有旧远控窗（如从仅观看升级为控制模式），仅替换该设备窗口，保留其它并行会话。
        if (_streamSessions.Remove(deviceId, out var previous))
            _ = previous.Controller.RequestCloseAsync();

        var controller = new RemoteStreamSessionController(
            session,
            _ctrl,
            DispatcherQueue,
            () => _closed ? null : ShellRoot.XamlRoot,
            () => { if (!_closed) { AppWindow.Show(); Activate(); } },
            OnSessionClosed,
            OpenToolSession,
            hasOpenToolWindows: () => _openToolDeviceIds.Values.Any(id => id == deviceId));
        _sessions.Add(controller);
        _streamSessions[deviceId] = (session, controller);
        UpdateSleepPrevention();
        RefreshAll();
    }

    private void OpenToolSession(DeviceItem device, KfrRdSessionMode mode) => _ = ConnectDeviceAsync(device, mode);

    private void OnSessionClosed(ISessionHandle session)
    {
        _sessions.Remove(session);
        _openToolDeviceIds.TryRemove(session, out _);
        UpdateSleepPrevention();
        string? closedDeviceId = null;
        foreach (var (deviceId, entry) in _streamSessions)
        {
            if (ReferenceEquals(entry.Controller, session))
            {
                closedDeviceId = deviceId;
                break;
            }
        }
        if (closedDeviceId is null) return;
        _streamSessions.Remove(closedDeviceId);
        RefreshAll();
    }

    private void UpdateSleepPrevention() =>
        _ctrl.SetActiveSessions(_sessions.Count != 0 || _incomingConnected.Count != 0);

    private void FocusDeviceSession(string deviceId)
    {
        if (_streamSessions.TryGetValue(deviceId, out var entry))
            entry.Controller.Activate();
    }

    private void DisconnectDeviceSession(string deviceId)
    {
        if (!_streamSessions.Remove(deviceId, out var entry)) return;
        _ = entry.Controller.RequestCloseAsync();
        RefreshAll();
    }

    private void SelectDevice(string id) { _route = RouteKind.DeviceDetail; _selectedDeviceId = id; RefreshAll(); }
    private void Navigate(RouteKind route) { _route = route; RefreshAll(); }
    private void OnToggleOwnedSection(object sender, RoutedEventArgs e) { _ownedExpanded = !_ownedExpanded; OwnedChevron.Glyph = _ownedExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnToggleAssistSection(object sender, RoutedEventArgs e) { _assistExpanded = !_assistExpanded; AssistChevron.Glyph = _assistExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnAllDevicesClick(object sender, RoutedEventArgs e) => Navigate(RouteKind.AllDevices);
    private async void OnSyncClick(object sender, RoutedEventArgs e) => await RefreshRustDeskPeersAsync(showError: true);

    private void OnAccountFlyoutOpening(object? sender, object e)
    {
        AccountFlyout.Content = AccountFlyoutView.Build(
            _ctrl,
            () => Navigate(RouteKind.AllDevices),
            () => { _settingsTab = 4; Navigate(RouteKind.Settings); },
            () => RefreshRustDeskPeersAsync(showError: false),
            () => AccountFlyout.Hide());
    }

    private void OnRustDeskEvent(KfrRdEvent message)
    {
        if (message.Type == "peers_changed")
            DispatcherQueue.TryEnqueue(async () => await RefreshRustDeskPeersAsync(showError: false));
        if (message.ConnectionId is { } id && message.Type is "incoming_request" or "incoming_connected" or "incoming_closed")
            DispatcherQueue.TryEnqueue(() => HandleIncomingEvent(id, message));
    }

    private void HandleIncomingEvent(uint id, KfrRdEvent message)
    {
        if (_closed) return;
        switch (message.Type)
        {
            case "incoming_request":
                if (message.Authorized != false || _pendingRequestDialogs.ContainsKey(id) || _incomingConnected.ContainsKey(id))
                    return;
                _ = ShowIncomingRequestDialogAsync(id, message);
                break;
            case "incoming_connected":
                if (_pendingRequestDialogs.TryGetValue(id, out var pending)) pending.Hide();
                _incomingConnected[id] = message;
                UpdateSleepPrevention();
                UpdateIncomingPrivacy();
                RebuildIncomingBanner();
                break;
            case "incoming_closed":
                _incomingConnected.Remove(id);
                UpdateSleepPrevention();
                UpdateIncomingPrivacy();
                if (_pendingRequestDialogs.TryGetValue(id, out var dialog))
                {
                    _remoteClosedRequests.Add(id);
                    dialog.Hide();
                }
                RebuildIncomingBanner();
                break;
        }
    }

    private void UpdateIncomingPrivacy()
    {
        bool requested = _incomingConnected.Count > 0 && _ctrl.BlockLocalScreenOnControl;
        if (_incomingPrivacyRequested == requested) return;
        _incomingPrivacyRequested = requested;
        bool applied = _privacyCurtain.SetEnabled(requested);
        var diagnostics = _ctrl.Diagnostics;
        _ = Task.Run(() => diagnostics.Log(requested && !applied ? "WARN" : "INFO", "connection", requested
            ? (applied ? "已启用本机隐私屏遮挡（远端画面不受影响）。" : "系统拒绝启用 WDA_EXCLUDEFROMCAPTURE 隐私屏，已自动放弃遮挡。")
            : "入站远控隐私屏已关闭。"));
    }

    private void RebuildOnboardingBanner()
    {
        OnboardingHost.Children.Clear();
        if (_ctrl.SetupChecklistDismissed) return;
        OnboardingHost.Children.Add(SetupChecklistBanner.Build(_ctrl, () => OnboardingHost.Children.Clear()));
    }

    private void OnPreferenceSaveFailed() => DispatcherQueue.TryEnqueue(() =>
    {
        if (!_closed) ShowPreferenceError("无法保存 Windows 设置，请检查设置文件夹权限。");
    });

    private void ShowPreferenceError(string message)
    {
        PreferenceStatus.Message = message;
        PreferenceStatus.IsOpen = true;
    }

    private void RebuildIncomingBanner()
    {
        IncomingStatusHost.Children.Clear();
        if (_incomingConnected.Count == 0) return;

        string summary;
        if (_incomingConnected.Count == 1)
        {
            var only = _incomingConnected.Values.First();
            string formattedId = KfrRdBridgeClient.FormatDeviceId(only.PeerId);
            string who = string.IsNullOrWhiteSpace(only.Name) ? $"ID {formattedId}" : $"{only.Name}（ID {formattedId}）";
            summary = $"{who} 正在控制此电脑";
        }
        else
        {
            var names = _incomingConnected.Values.Select(item =>
                string.IsNullOrWhiteSpace(item.Name) ? KfrRdBridgeClient.FormatDeviceId(item.PeerId) : item.Name);
            summary = $"{_incomingConnected.Count} 台设备正在控制此电脑（{string.Join("、", names)}）";
        }

        var disconnectAll = UiFactory.SecondaryButton("断开所有远控");
        disconnectAll.Click += async (_, _) =>
        {
            disconnectAll.IsEnabled = false;
            uint[] ids = _incomingConnected.Keys.ToArray();
            try
            {
                await Task.Run(() =>
                {
                    foreach (uint connId in ids) _ctrl.RustDesk.DisconnectIncoming(connId);
                });
            }
            catch (KfrRdBridgeException error)
            {
                if (!_closed && ShellRoot.XamlRoot is { } xamlRoot)
                    await UiFactory.ShowMessageAsync(xamlRoot, "断开远控失败", error.Message);
                disconnectAll.IsEnabled = true;
            }
        };

        var banner = new InfoBar
        {
            IsOpen = true,
            IsClosable = false,
            Severity = InfoBarSeverity.Informational,
            Title = "被控中",
            Message = summary,
            ActionButton = disconnectAll,
            Margin = new Thickness(24, 12, 24, 0),
        };
        IncomingStatusHost.Children.Add(banner);
    }

    private async Task ShowIncomingRequestDialogAsync(uint id, KfrRdEvent message)
    {
        if (_closed || ShellRoot.XamlRoot is not { } xamlRoot) return;

        string formattedId = KfrRdBridgeClient.FormatDeviceId(message.PeerId);
        string meta = string.IsNullOrWhiteSpace(message.Ip) ? $"ID {formattedId}" : $"ID {formattedId} · {message.Ip}";

        var callerText = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
        callerText.Children.Add(new TextBlock
        {
            Text = string.IsNullOrWhiteSpace(message.Name) ? "未知设备" : message.Name,
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = UiFactory.SubtleText,
        });
        var metaText = UiFactory.Caption(meta);
        metaText.FontFamily = UiFactory.MonoFont;
        callerText.Children.Add(metaText);

        var callerRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10 };
        callerRow.Children.Add(UiFactory.Icon("\uE7F4", 20, UiFactory.MutedText));
        callerRow.Children.Add(callerText);

        var body = new StackPanel { Spacing = 12 };
        body.Children.Add(UiFactory.Caption("通过设备 ID 与一次性密码验证"));
        body.Children.Add(new Border
        {
            CornerRadius = UiFactory.ControlRadius,
            Background = UiFactory.SubtleBg,
            Padding = new Thickness(12, 10, 12, 10),
            Child = callerRow,
        });

        int remaining = 30;
        var dialog = new ContentDialog
        {
            XamlRoot = xamlRoot,
            Title = "有设备请求控制此电脑",
            Content = body,
            PrimaryButtonText = "允许",
            CloseButtonText = $"拒绝（{remaining}）",
            DefaultButton = ContentDialogButton.Primary,
        };

        var timer = DispatcherQueue.CreateTimer();
        timer.Interval = TimeSpan.FromSeconds(1);
        timer.Tick += (_, _) =>
        {
            remaining--;
            if (remaining <= 0)
            {
                timer.Stop();
                dialog.Hide();
            }
            else
            {
                dialog.CloseButtonText = $"拒绝（{remaining}）";
            }
        };

        _pendingRequestDialogs[id] = dialog;
        timer.Start();
        ContentDialogResult result;
        try
        {
            result = await dialog.ShowAsync();
        }
        finally
        {
            timer.Stop();
            _pendingRequestDialogs.Remove(id);
        }

        if (_closed || _remoteClosedRequests.Remove(id)) return;
        try
        {
            if (result == ContentDialogResult.Primary)
                await Task.Run(() => _ctrl.RustDesk.AcceptIncoming(id));
            else
                await Task.Run(() => _ctrl.RustDesk.RejectIncoming(id));
        }
        catch (KfrRdBridgeException error)
        {
            if (!_closed && ShellRoot.XamlRoot is { } root)
                await UiFactory.ShowMessageAsync(root, "处理连接请求失败", error.Message);
        }
    }

    private async Task RefreshRustDeskPeersAsync(bool showError)
    {
        if (_closed) return;
        try
        {
            await _ctrl.RefreshRustDeskPeersAsync();
            if (!_closed)
            {
                RebuildSidebar();
                if (_updateAllDevices is { } update)
                    update(_ctrl.RustDeskPeers.Prepend(_ctrl.LocalDeviceItem));
                else if (_updateDirectDevices is { } updateDirect)
                    updateDirect(_ctrl.RustDeskPeers);
                else if (_route == RouteKind.DeviceDetail) RenderStage();
            }
        }
        catch (Exception error)
        {
            if (showError && !_closed && ShellRoot.XamlRoot is { } xamlRoot)
                await UiFactory.ShowMessageAsync(xamlRoot, "同步设备失败", error.Message);
            else System.Diagnostics.Debug.WriteLine($"读取 RustDesk 设备失败（{error.GetType().Name}）。");
        }
    }

    private async Task RefreshServerStateAsync(bool showPeerError)
    {
        if (_closed) return;
        var peers = RefreshRustDeskPeersAsync(showPeerError);
        try
        {
            var identity = await _ctrl.RefreshLocalIdentityAsync();
            if (!_closed)
            {
                if (_updateAllDevices is { } update)
                    update(_ctrl.RustDeskPeers.Prepend(_ctrl.LocalDeviceItem));
                else if (_route == RouteKind.DeviceDetail && _selectedDeviceId == AppShellController.LocalSelfId)
                    RenderStage();
                _updateAssistIdentity?.Invoke(identity);
            }
        }
        catch (KfrRdBridgeException error)
        {
            System.Diagnostics.Debug.WriteLine($"读取本机 ID 失败（{error.GetType().Name}）。");
        }
        await peers;
    }

    private async Task ChangeRustDeskPeerAsync(string method, object parameters)
    {
        try
        {
            await _ctrl.ChangeRustDeskPeerAsync(method, parameters);
            RefreshAll();
        }
        catch (Exception error)
        {
            if (ShellRoot.XamlRoot is { } xamlRoot)
                await UiFactory.ShowMessageAsync(xamlRoot, "更新设备失败", error.Message);
        }
    }

    private async Task RemoveRustDeskPeerAsync(DeviceItem device)
    {
        try
        {
            await _ctrl.ChangeRustDeskPeerAsync("remove_peer", new { id = device.Id });
            _ctrl.SetWakeOnLanMac(device.Id, null);
            RefreshAll();
        }
        catch (Exception error)
        {
            if (ShellRoot.XamlRoot is { } xamlRoot)
                await UiFactory.ShowMessageAsync(xamlRoot, "移除设备失败", error.Message);
        }
    }

    private async Task SendWakeOnLanAsync(DeviceItem device)
    {
        if (_closed || ShellRoot.XamlRoot is not { } xamlRoot) return;
        string? mac = _ctrl.GetWakeOnLanMac(device.Id);
        if (mac is null)
        {
            await EditRustDeskAliasAsync(device, promptForWol: true);
            return;
        }
        try
        {
            await _ctrl.SendWakeOnLanAsync(device.Id);
            if (!_closed && ShellRoot.XamlRoot is { } root)
                await UiFactory.ShowMessageAsync(root, "远程唤醒 (WOL)", $"已向「{device.DisplayName}」（{mac}）发送远程唤醒信号（WOL）。");
        }
        catch (Exception error)
        {
            if (!_closed && ShellRoot.XamlRoot is { } root)
                await UiFactory.ShowMessageAsync(root, "远程唤醒失败", error.Message);
        }
    }

    private async Task EditRustDeskAliasAsync(DeviceItem device, bool promptForWol = false)
    {
        if (ShellRoot.XamlRoot is not { } xamlRoot) return;
        string currentAlias = string.IsNullOrWhiteSpace(device.Alias) ? "" : device.Alias.Trim();
        string initialName = string.IsNullOrWhiteSpace(device.Alias) ? device.Id : device.Alias;
        var aliasBox = new TextBox { Header = "设备别名", Text = initialName };
        var macBox = new TextBox
        {
            Header = "远程唤醒 MAC 地址（可选）",
            PlaceholderText = "例如 AA:BB:CC:DD:EE:FF",
            Text = _ctrl.GetWakeOnLanMac(device.Id) ?? "",
        };
        var errorText = UiFactory.Caption("", UiFactory.DangerRed);
        errorText.Visibility = Visibility.Collapsed;

        var body = new StackPanel { Spacing = 10 };
        if (promptForWol)
            body.Children.Add(UiFactory.Caption("请先填写该设备的网卡 MAC 地址，保存后即可发送远程唤醒（WOL）。"));
        body.Children.Add(aliasBox);
        body.Children.Add(macBox);
        body.Children.Add(errorText);

        var dialog = new ContentDialog
        {
            Title = "编辑设备别名与 MAC",
            XamlRoot = xamlRoot,
            Content = body,
            PrimaryButtonText = "保存",
            CloseButtonText = "取消",
            DefaultButton = ContentDialogButton.Primary,
        };
        dialog.PrimaryButtonClick += (_, args) =>
        {
            string rawMac = macBox.Text.Trim();
            if (rawMac.Length > 0 && !WakeOnLanAddress.IsValid(rawMac))
            {
                args.Cancel = true;
                errorText.Text = "MAC 地址格式无效，请输入 12 位十六进制地址（例如 AA:BB:CC:DD:EE:FF）。";
                errorText.Visibility = Visibility.Visible;
            }
            else
            {
                errorText.Visibility = Visibility.Collapsed;
            }
        };

        if (await dialog.ShowAsync() != ContentDialogResult.Primary) return;

        _ctrl.SetWakeOnLanMac(device.Id, macBox.Text);
        string nextAlias = aliasBox.Text.Trim();
        bool aliasChanged = !string.Equals(nextAlias, currentAlias, StringComparison.Ordinal) &&
                            !(currentAlias.Length == 0 && string.Equals(nextAlias, device.Id, StringComparison.Ordinal));
        if (aliasChanged && !device.Id.Contains(':'))
            await ChangeRustDeskPeerAsync("set_peer_alias", new { id = device.Id, alias = nextAlias });
        else
            RefreshAll();
    }
}

/// <summary>
/// 入站被控时在本机物理屏呈现黑屏遮挡，通过 WDA_EXCLUDEFROMCAPTURE 保证远端采集画面完全可见。
/// </summary>
internal sealed class IncomingPrivacyCurtain : IDisposable
{
    private const string CurtainClassName = "KenFutRemotePrivacyCurtain";
    private const uint WS_POPUP = 0x80000000;
    private const uint WS_EX_TOPMOST = 0x00000008;
    private const uint WS_EX_TRANSPARENT = 0x00000020;
    private const uint WS_EX_TOOLWINDOW = 0x00000080;
    private const uint WS_EX_NOACTIVATE = 0x08000000;
    private const uint WDA_EXCLUDEFROMCAPTURE = 0x00000011;
    private const int SW_SHOWNOACTIVATE = 4;
    private const int SM_XVIRTUALSCREEN = 76;
    private const int SM_YVIRTUALSCREEN = 77;
    private const int SM_CXVIRTUALSCREEN = 78;
    private const int SM_CYVIRTUALSCREEN = 79;
    private const int BLACK_BRUSH = 4;

    private delegate IntPtr WndProcDelegate(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
    private static readonly WndProcDelegate CurtainProc = DefWindowProcW;
    private static readonly object ClassLock = new();
    private static bool _classRegistered;
    private IntPtr _hwnd;

    public bool SetEnabled(bool enabled)
    {
        if (!enabled)
        {
            DestroyCurtain();
            return true;
        }
        if (_hwnd != IntPtr.Zero) return true;
        IntPtr hInstance = GetModuleHandleW(null);
        lock (ClassLock)
        {
            if (!_classRegistered)
            {
                var wc = new WNDCLASSEXW
                {
                    cbSize = (uint)Marshal.SizeOf<WNDCLASSEXW>(),
                    lpfnWndProc = Marshal.GetFunctionPointerForDelegate(CurtainProc),
                    hInstance = hInstance,
                    hbrBackground = GetStockObject(BLACK_BRUSH),
                    lpszClassName = CurtainClassName,
                };
                _classRegistered = RegisterClassExW(in wc) != 0;
            }
        }
        if (!_classRegistered) return false;

        int x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        int y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        int w = Math.Max(1, GetSystemMetrics(SM_CXVIRTUALSCREEN));
        int h = Math.Max(1, GetSystemMetrics(SM_CYVIRTUALSCREEN));
        IntPtr hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CurtainClassName,
            "",
            WS_POPUP,
            x, y, w, h,
            IntPtr.Zero, IntPtr.Zero, hInstance, IntPtr.Zero);
        if (hwnd == IntPtr.Zero) return false;

        // 必须先成功排除于屏幕采集之外，再显示窗口，绝不黑掉远端画面。
        if (!SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE))
        {
            DestroyWindow(hwnd);
            return false;
        }
        _hwnd = hwnd;
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        return true;
    }

    public void Dispose() => DestroyCurtain();

    private void DestroyCurtain()
    {
        if (_hwnd == IntPtr.Zero) return;
        DestroyWindow(_hwnd);
        _hwnd = IntPtr.Zero;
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

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern ushort RegisterClassExW(in WNDCLASSEXW wc);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(uint exStyle, string cls, string title, uint style,
        int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr inst, IntPtr param);
    [DllImport("user32.dll")] private static extern IntPtr DefWindowProcW(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr hwnd, int cmd);
    [DllImport("user32.dll")] private static extern bool SetWindowDisplayAffinity(IntPtr hwnd, uint dwAffinity);
    [DllImport("user32.dll")] private static extern int GetSystemMetrics(int nIndex);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr GetModuleHandleW(string? name);
    [DllImport("gdi32.dll")] private static extern IntPtr GetStockObject(int fnObject);
}
