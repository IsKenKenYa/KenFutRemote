// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin WinUI 3 navigation container & lifecycle shell (strictly <= 200 lines per AGENTS.md Rule 1).

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Views;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics;

namespace KenFutRemote.WinUI;

public sealed partial class MainWindow : Window
{
    private enum RouteKind { DeviceDetail, DirectDevices, AllDevices, RemoteAssist, Settings }
    private enum SidecarTool { Files, Terminal, Ports }

    private readonly AppShellController _ctrl;
    private bool _closed;
    private bool _allowClose;
    private RouteKind _route = RouteKind.DeviceDetail;
    private string _selectedDeviceId = AppShellController.LocalSelfId;
    private int _settingsTab;
    private bool _ownedExpanded = true, _sharedExpanded = true, _assistExpanded = true;
    private ActiveStreamSession? _activeSession;
    private StreamSessionWindow? _streamWindow;

    internal MainWindow(AppShellController controller)
    {
        _ctrl = controller;
        InitializeComponent();
        ConfigureWindowChrome();
        RefreshAll();
        _ctrl.RustDesk.EventReceived += OnRustDeskEvent;
        ShellRoot.Loaded += async (_, _) => await RefreshRustDeskPeersAsync(showError: false);
        AppWindow.Closing += async (_, args) =>
        {
            if (_allowClose) return;
            args.Cancel = true;
            if (_closed) return;
            _closed = true;
            _ctrl.RustDesk.EventReceived -= OnRustDeskEvent;
            var stream = _streamWindow;
            _streamWindow = null;
            if (stream is not null) await stream.RequestCloseAsync();
            try { await Task.Run(_ctrl.Dispose); }
            finally { _allowClose = true; Close(); }
        };
    }

    private void ConfigureWindowChrome()
    {
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(HeaderDragSpacer);
        AppWindow.Resize(new SizeInt32(1140, 720));
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico"));
        BrandLogoImage.Source = new SvgImageSource(new Uri("ms-appx:///Assets/logo.svg"));
        ShellRoot.ActualThemeChanged += (_, _) =>
        {
            ApplyTitleBarTheme();
            RebuildSidebar();
            RenderStage();
        };
        ApplyTitleBarTheme();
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
        OwnedSectionTitle.Text = AppStrings.T("nav.my_devices");
        SharedSectionTitle.Text = "RustDesk 设备";
        AssistSectionTitle.Text = AppStrings.T("nav.remote_assist");
        RebuildSidebar();
        RenderStage();
    }

    private void RebuildSidebar()
    {
        SidebarHostStatusHost.Children.Clear();
        if (_activeSession is not null)
        {
            SidebarHostStatusHost.Children.Add(SidebarRenderer.BuildHostStatusCard(
                true,
                _activeSession.Device.DisplayName,
                () => _streamWindow?.Activate()));
        }

        OwnedDevicesPanel.Children.Clear();
        if (_ownedExpanded)
        {
            foreach (var d in _ctrl.BuildOwnedDevices())
                OwnedDevicesPanel.Children.Add(SidebarRenderer.NavButton(d.DisplayName, "\uE7F4", _route == RouteKind.DeviceDetail && _selectedDeviceId == d.Id, d.IsOnline, () => SelectDevice(d.Id)));
            OwnedDevicesPanel.Children.Add(SidebarRenderer.NavButton(AppStrings.T("nav.add_direct"), "\uE710", _route == RouteKind.DirectDevices, null, () => Navigate(RouteKind.DirectDevices)));
            OwnedDevicesPanel.Children.Add(SidebarRenderer.NavButton(AppStrings.T("nav.all_devices"), "\uF0E2", _route == RouteKind.AllDevices, null, () => Navigate(RouteKind.AllDevices)));
        }

        SharedDevicesPanel.Children.Clear();
        if (_sharedExpanded)
        {
            foreach (var peer in _ctrl.RustDeskPeers)
                SharedDevicesPanel.Children.Add(SidebarRenderer.NavButton(peer.DisplayName, "\uE7F4",
                    _route == RouteKind.DeviceDetail && _selectedDeviceId == peer.Id, peer.IsOnline, () => SelectDevice(peer.Id)));
        }

        AssistPanel.Children.Clear();
        if (_assistExpanded)
        {
            AssistPanel.Children.Add(SidebarRenderer.NavButton(AppStrings.T("nav.start_assist"), "\uE710", _route == RouteKind.RemoteAssist, null, () => Navigate(RouteKind.RemoteAssist)));
            AssistPanel.Children.Add(SidebarRenderer.NavButton(AppStrings.T("nav.settings"), "\uE713", _route == RouteKind.Settings, null, () => Navigate(RouteKind.Settings)));
        }
    }

    private void RenderStage()
    {
        HeaderLeftHost.Children.Clear();
        MainStageHost.Children.Clear();
        var banner = SidebarRenderer.BuildHealthBanner(_ctrl.SystemSetup.Snapshot, _ctrl.UnifiedHost.IsRunning, _ctrl.UnifiedHost.LastError,
            async clean => { var r = await _ctrl.RunSystemFixAsync(clean); RefreshAll(); return r; },
            (t, m) => _ = UiFactory.ShowMessageAsync(Content.XamlRoot, t, m, AppStrings.T("action.ok")));
        var allOwned = _ctrl.BuildOwnedDevices();

        switch (_route)
        {
            case RouteKind.DeviceDetail:
                var dev = allOwned.Concat(_ctrl.RustDeskPeers).FirstOrDefault(d => d.Id == _selectedDeviceId) ?? _ctrl.LocalDeviceItem;
                bool rustDeskPeer = _ctrl.RustDeskPeers.Any(peer => peer.Id == dev.Id);
                HeaderLeftHost.Children.Add(UiFactory.Status(
                    AppStrings.T(dev.IsOnline ? "status.online" : "status.offline"), "\uE7F4", dev.IsOnline));
                HeaderLeftHost.Children.Add(UiFactory.Title(dev.DisplayName, 16));
                bool paired = dev.ObservedAddress is not null && _ctrl.State.SavedHosts.Any(h => h.Endpoint == dev.ObservedAddress && h.Paired);
                MainStageHost.Children.Add(DeviceStageView.BuildDetail(
                    dev, _activeSession?.Device.Id == dev.Id ? _activeSession : null, _ctrl.CurrentStreamSettings(), paired, dev.Id == AppShellController.LocalSelfId, banner,
                    (d, p) => _ = ConnectDeviceAsync(d, p),
                    () => _streamWindow?.Activate(), DisconnectActiveSession,
                    d =>
                    {
                        if (rustDeskPeer) _ = ChangeRustDeskPeerAsync("remove_peer", new { id = d.Id });
                        else _ = RemoveHostAsync(d.ObservedAddress, selectLocal: true);
                    },
                    onToggleFavorite: rustDeskPeer ? d => _ = ChangeRustDeskPeerAsync("set_peer_favorite",
                        new { id = d.Id, favorite = !d.DisplayName.StartsWith("★ ", StringComparison.Ordinal) }) : null,
                    onEditAddressBook: rustDeskPeer ? d => _ = EditRustDeskAliasAsync(d) : null,
                    onFileTransfer: rustDeskPeer ? null : d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Files),
                    onTerminal: rustDeskPeer ? null : d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Terminal),
                    onPortForward: rustDeskPeer ? null : d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Ports),
                    isRustDesk: rustDeskPeer,
                    onStreamSettings: () => { _settingsTab = 2; Navigate(RouteKind.Settings); }));
                break;

            case RouteKind.DirectDevices:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("direct.title"), 16));
                MainStageHost.Children.Add(DirectDevicesView.Build(_ctrl.State, banner,
                    async (ep, code, alias) => { var r = await _ctrl.PairAndSaveHostAsync(ep, code, alias); RefreshAll(); return r; },
                    h => { SelectDevice(h.Id); var item = _ctrl.BuildOwnedDevices().FirstOrDefault(d => d.Id == h.Id); if (item is not null) _ = MainWindowDialogs.ConnectDeviceAsync(Content.XamlRoot, _ctrl, item, SharePermission.Control, RefreshAll, OpenStreamWindow); },
                    ep => _ = RemoveHostAsync(ep, selectLocal: false),
                    pub => _ = UpdateStateAsync(() => _ctrl.Store.RevokePairedClient(pub), "撤销配对")));
                break;

            case RouteKind.AllDevices:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("nav.all_devices"), 16));
                var pairedSet = _ctrl.State.SavedHosts.Where(h => h.Paired).Select(h => h.Endpoint).ToHashSet(StringComparer.OrdinalIgnoreCase);
                MainStageHost.Children.Add(DeviceStageView.BuildAllDevices(
                    allOwned.Concat(_ctrl.RustDeskPeers).ToArray(),
                    pairedSet,
                    d => SelectDevice(d.Id),
                    (d, p) => _ = ConnectDeviceAsync(d, p),
                    d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Files),
                    d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Terminal),
                    _ctrl.RustDeskPeers.Select(peer => peer.Id).ToHashSet()));
                break;

            case RouteKind.RemoteAssist:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("nav.remote_assist"), 16));
                MainStageHost.Children.Add(RemoteAssistView.BuildRustDesk(_ctrl.RustDesk, (id, password, platform, viewOnly) =>
                    OpenStreamSession(_ctrl.ConnectRustDesk(id, password, platform, viewOnly))));
                MainStageHost.Children.Add(RemoteAssistView.Build(
                    _ctrl.State, _ctrl.LanAddress, _ctrl.UnifiedHost.IsRunning, _ctrl.UnifiedHost.LastError,
                    _ctrl.TempAssistCode, _ctrl.ShowAssistCode, banner,
                    on => { _ctrl.State.Preferences.AllowRemoteAssist = on; _ = SavePreferencesAsync(_ctrl.State.Preferences); },
                    on => { _ctrl.State.Preferences.AllowUnattendedPaired = on; _ = SavePreferencesAsync(_ctrl.State.Preferences); },
                    () => { _ctrl.ShowAssistCode = !_ctrl.ShowAssistCode; RenderStage(); },
                    () => { _ctrl.RotateTempCode(); RenderStage(); },
                    pol => { _ctrl.State.Preferences.AssistCodePolicy = pol; _ = SavePreferencesAsync(_ctrl.State.Preferences); },
                    () => _ = MainWindowDialogs.EditCustomCodeAsync(Content.XamlRoot, _ctrl, RefreshAll),
                    async (ep, code) => { var (ok, msg, t) = await _ctrl.TemporaryAssistAuthAsync(ep, code); if (ok && t is not null) OpenStreamWindow(t, SharePermission.Control); return (ok, msg); }));
                break;

            case RouteKind.Settings:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("nav.preferences"), 16));
                MainStageHost.Children.Add(SettingsView.Build(
                    _settingsTab, _ctrl.State, _ctrl.Store.Info, _ctrl.SystemSetup.Snapshot,
                    BuildHostLiveState(), _ctrl.GpuReport, _ctrl.ClientPolicy, _ctrl.HostPolicy,
                    _ctrl.RustDesk, _ctrl.Diagnostics,
                    tab => { _settingsTab = tab; RenderStage(); },
                    prefs => _ = SavePreferencesAsync(prefs),
                    async clean => { var r = await _ctrl.RunSystemFixAsync(clean); RefreshAll(); return r; },
                    () => _ = RefreshSystemAsync(),
                    () => Task.Run(() => _ctrl.Diagnostics.ExportDiagnosticBundle(_ctrl.GpuReport, _ctrl.RustCore)),
                    () => _ctrl.KeyboardMapping, _ctrl.SetKeyboardMapping));
                break;
        }
    }

    /// <summary>
    /// 把主机侧实时状态打包给设置页：权限位图来自 kfr_core_host_granted_permissions，
    /// 静态帧率来自正在运行的采集循环，界面只回显与下发，不维护第二份状态。
    /// </summary>
    private HostLiveState BuildHostLiveState() => new(
        _ctrl.UnifiedHost.IsRunning,
        _ctrl.UnifiedHost.LastError,
        _ctrl.UnifiedHost.GrantedPermissions(),
        _ctrl.UnifiedHost.StaticFps,
        _ctrl.UnifiedHost.LastAudioError,
        async mask =>
        {
            await UpdateStateAsync(() =>
            {
                if (!_ctrl.UnifiedHost.IsRunning) return false;
                _ctrl.UnifiedHost.SetPermissions(mask);
                return true;
            }, "更新远端权限");
        },
        fps =>
        {
            _ctrl.UnifiedHost.StaticFps = fps;
            _ctrl.State.Preferences.StaticFps = fps;
            _ = SavePreferencesAsync(_ctrl.State.Preferences);
        });

    private async Task SavePreferencesAsync(KfrPreferencesDto preferences)
    {
        if (!await _ctrl.SavePreferencesAsync(preferences) && !_closed)
            await UiFactory.ShowMessageAsync(Content.XamlRoot, "保存设置失败", "请检查状态目录权限后重试。");
        RefreshAll();
    }

    private async Task<bool> UpdateStateAsync(Func<bool> action, string title)
    {
        bool ok = await _ctrl.WithStateStoreAsync(action);
        if (!ok && !_closed)
            await UiFactory.ShowMessageAsync(Content.XamlRoot, $"{title}失败", "请检查状态目录权限后重试。");
        RefreshAll();
        return ok;
    }

    private async Task RemoveHostAsync(string? endpoint, bool selectLocal)
    {
        if (endpoint is null) return;
        if (await UpdateStateAsync(() => _ctrl.Store.RemoveHost(endpoint), "移除设备") && selectLocal && !_closed)
            SelectDevice(AppShellController.LocalSelfId);
    }

    private async Task RefreshSystemAsync()
    {
        await Task.Run(() =>
        {
            _ctrl.SystemSetup.RefreshFast();
            _ctrl.StartHostIfStopped();
            _ctrl.RefreshLanAddress();
        });
        RefreshAll();
    }

    private async Task ConnectDeviceAsync(DeviceItem device, SharePermission permission)
    {
        if (_activeSession?.Device.Id == device.Id && _streamWindow is { } live)
        {
            live.SetViewOnly(permission == SharePermission.ViewOnly);
            live.Activate();
            return;
        }
        if (_ctrl.RustDeskPeers.Any(peer => peer.Id == device.Id))
        {
            var password = new PasswordBox { Header = "设备密码" };
            var dialog = new ContentDialog
            {
                XamlRoot = Content.XamlRoot, Title = device.DisplayName, Content = password,
                PrimaryButtonText = "连接", CloseButtonText = "取消",
            };
            if (await dialog.ShowAsync() == ContentDialogResult.Primary)
                OpenStreamSession(_ctrl.ConnectRustDesk(device.Id, password.Password, device.Platform,
                    permission == SharePermission.ViewOnly));
            return;
        }
        await MainWindowDialogs.ConnectDeviceAsync(Content.XamlRoot, _ctrl, device, permission, RefreshAll, OpenStreamWindow);
    }

    private void OpenStreamWindow(DeviceItem device, SharePermission permission)
    {
        var settings = _ctrl.CurrentStreamSettings();
        string sid = device.LanDirectSessionId ?? Guid.NewGuid().ToString("N");
        OpenStreamSession(new ActiveStreamSession
        {
            Id = sid, Device = device, Settings = settings,
            EffectivePermission = permission, NegotiatedRoute = ConnectionRoute.L1DirectUdp,
        });
    }

    private void OpenStreamSession(ActiveStreamSession session)
    {
        if (_closed) return;
        DisconnectActiveSession();
        _activeSession = session;
        if (session.RdTarget is null)
            _ctrl.RustCore.BeginLocalSession(session.Device.Id, session.Id, ConnectionRoute.L1DirectUdp, session.Settings,
                Math.Max(1280, _ctrl.GpuReport.PrimaryDisplay.Width), Math.Max(720, _ctrl.GpuReport.PrimaryDisplay.Height));
        StreamSessionWindow? window = null;
        window = new StreamSessionWindow(
            _activeSession,
            _ctrl.GpuReport.AllowTearingDirectFlipReady,
            _ctrl.GpuReport.PrimaryDisplay.RefreshHz,
            _ctrl.RustCore,
            _ctrl.ClientPolicy,
            _ctrl.Diagnostics,
            _ => DispatcherQueue.TryEnqueue(() =>
            {
                if (!ReferenceEquals(_streamWindow, window)) return;
                _streamWindow = null;
                DisconnectActiveSession();
            }),
            _ctrl);
        _streamWindow = window;
        window.Activate();
        RebuildSidebar();
        RenderStage();
    }

    private void DisconnectActiveSession()
    {
        if (_closed) return;
        if (_activeSession is { RdTarget: null } s) _ctrl.RustCore.Disconnect(s.Id);
        _activeSession = null;
        if (_streamWindow is { } w) { _streamWindow = null; _ = w.RequestCloseAsync(); }
        RebuildSidebar();
        RenderStage();
    }

    private void SelectDevice(string id) { _route = RouteKind.DeviceDetail; _selectedDeviceId = id; RebuildSidebar(); RenderStage(); }
    private void Navigate(RouteKind r) { _route = r; RebuildSidebar(); RenderStage(); }
    private void OnToggleOwnedSection(object sender, RoutedEventArgs e) { _ownedExpanded = !_ownedExpanded; OwnedChevron.Glyph = _ownedExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnToggleSharedSection(object sender, RoutedEventArgs e) { _sharedExpanded = !_sharedExpanded; SharedChevron.Glyph = _sharedExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnToggleAssistSection(object sender, RoutedEventArgs e) { _assistExpanded = !_assistExpanded; AssistChevron.Glyph = _assistExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnAllDevicesClick(object sender, RoutedEventArgs e) => Navigate(RouteKind.AllDevices);
    private void OnGpuDiagnosticsClick(object sender, RoutedEventArgs e) { _settingsTab = 4; Navigate(RouteKind.Settings); }
    private void OnSettingsClick(object sender, RoutedEventArgs e) => Navigate(RouteKind.Settings);

    private async Task OpenSidecarToolForDeviceAsync(DeviceItem d, SidecarTool tool)
    {
        bool isLocal = string.Equals(d.Id, AppShellController.LocalSelfId, StringComparison.Ordinal);
        string title = tool switch
        {
            SidecarTool.Terminal => "远程终端",
            SidecarTool.Ports => "端口映射",
            _ => "文件传输",
        };
        SidecarSessionContext? ctx = null;
        if (!isLocal)
        {
            if (_activeSession?.Device.Id == d.Id && _streamWindow?.CurrentSidecarContext() is { } active)
            {
                ctx = active;
            }
            else if (!string.IsNullOrWhiteSpace(d.ObservedAddress))
            {
                var res = await _ctrl.Store.DirectConnectAsync(d.ObservedAddress, null, false, Environment.MachineName);
                if (_closed) return;
                if (!res.Ok || !res.Accepted || string.IsNullOrWhiteSpace(res.SessionId) || string.IsNullOrWhiteSpace(res.SpkiSha256Hex))
                {
                    await UiFactory.ShowMessageAsync(
                        Content.XamlRoot,
                        $"无法打开{title}",
                        AppShellController.FormatConnectError(res),
                        AppStrings.T("action.ok"));
                    return;
                }
                ctx = new SidecarSessionContext(d.ObservedAddress, res.SpkiSha256Hex, res.SessionId);
            }
            else
            {
                await UiFactory.ShowMessageAsync(
                    Content.XamlRoot,
                    $"无法打开{title}",
                    "该设备尚无可用的直连地址，请先完成直连配对后再使用。",
                    AppStrings.T("action.ok"));
                return;
            }
        }
        UIElement content = tool switch
        {
            SidecarTool.Terminal => new TerminalSessionView(d.DisplayName, ctx),
            SidecarTool.Ports => new PortForwardPanelView(d.DisplayName, ctx),
            _ => new FileTransferSplitView(d.DisplayName, ctx, isLocal),
        };
        var win = new Window { Title = $"{title} · {d.DisplayName}", Content = content };
        win.AppWindow.Resize(tool == SidecarTool.Files ? new SizeInt32(960, 620) : new SizeInt32(820, 540));
        win.Activate();
    }

    private async void OnSyncClick(object sender, RoutedEventArgs e)
    {
        AppShellController.InvalidateLanIpCache();
        await RefreshSystemAsync();
        await RefreshRustDeskPeersAsync(showError: true);
    }

    private void OnRustDeskEvent(KfrRdEvent message)
    {
        if (message.Type == "peers_changed")
            DispatcherQueue.TryEnqueue(() => _ = RefreshRustDeskPeersAsync(showError: false));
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
                if (_route is RouteKind.AllDevices or RouteKind.DeviceDetail) RenderStage();
            }
        }
        catch (Exception error)
        {
            if (showError && !_closed)
                await UiFactory.ShowMessageAsync(Content.XamlRoot, "同步设备失败", error.Message, AppStrings.T("action.ok"));
            else System.Diagnostics.Debug.WriteLine($"读取 RustDesk 设备失败（{error.GetType().Name}）。");
        }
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
            await UiFactory.ShowMessageAsync(Content.XamlRoot, "更新设备失败", error.Message);
        }
    }

    private async Task EditRustDeskAliasAsync(DeviceItem device)
    {
        string name = device.DisplayName;
        if (name.StartsWith("★ ", StringComparison.Ordinal)) name = name[2..];
        var alias = new TextBox { Header = "设备别名", Text = name };
        var dialog = new ContentDialog
        {
            Title = "修改设备别名", XamlRoot = Content.XamlRoot, Content = alias,
            PrimaryButtonText = "保存", CloseButtonText = "取消",
        };
        if (await dialog.ShowAsync() == ContentDialogResult.Primary)
            await ChangeRustDeskPeerAsync("set_peer_alias", new { id = device.Id, alias = alias.Text.Trim() });
    }
}
