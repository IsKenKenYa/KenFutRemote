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
        AppWindow.Closing += async (_, args) =>
        {
            if (_allowClose) return;
            args.Cancel = true;
            if (_closed) return;
            _closed = true;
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
        SharedSectionTitle.Text = AppStrings.T("nav.shared_devices");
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
            if (_ctrl.SharedDevices.Count == 0)
                SharedDevicesPanel.Children.Add(new TextBlock { Text = AppStrings.T("nav.no_shared"), FontSize = 12, Foreground = UiFactory.MutedText, Margin = new Thickness(12, 4, 0, 4) });
            else
                foreach (var d in _ctrl.SharedDevices)
                    SharedDevicesPanel.Children.Add(SidebarRenderer.NavButton(d.DisplayName, "\uE7F4", _route == RouteKind.DeviceDetail && _selectedDeviceId == d.Id, d.IsOnline, () => SelectDevice(d.Id)));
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
                var dev = allOwned.Concat(_ctrl.SharedDevices).FirstOrDefault(d => d.Id == _selectedDeviceId) ?? _ctrl.LocalDeviceItem;
                HeaderLeftHost.Children.Add(UiFactory.Status(
                    AppStrings.T(dev.IsOnline ? "status.online" : "status.offline"), "\uE7F4", dev.IsOnline));
                HeaderLeftHost.Children.Add(UiFactory.Title(dev.DisplayName, 16));
                bool paired = dev.ObservedAddress is not null && _ctrl.State.SavedHosts.Any(h => h.Endpoint == dev.ObservedAddress && h.Paired);
                MainStageHost.Children.Add(DeviceStageView.BuildDetail(
                    dev, _activeSession?.Device.Id == dev.Id ? _activeSession : null, _ctrl.CurrentStreamSettings(), paired, dev.Id == AppShellController.LocalSelfId, banner,
                    (d, p) => _ = ConnectDeviceAsync(d, p),
                    () => _streamWindow?.Activate(), DisconnectActiveSession,
                    d => _ = RemoveHostAsync(d.ObservedAddress, selectLocal: true),
                    onToggleFavorite: _ctrl.AccountAuth.IsSignedIn ? d =>
                    {
                        bool isFav = d.DisplayName.StartsWith("★ ", StringComparison.Ordinal);
                        string fallbackAlias = isFav ? d.DisplayName[2..] : d.DisplayName;
                        _ = Task.Run(async () =>
                        {
                            try
                            {
                                var entries = await _ctrl.AccountAuth.ListAddressBookAsync();
                                var existing = entries.FirstOrDefault(e => string.Equals(e.DeviceId, d.Id, StringComparison.Ordinal));
                                string alias = !string.IsNullOrWhiteSpace(existing?.Alias) ? existing.Alias : fallbackAlias;
                                string group = existing?.GroupName ?? "";
                                var res = await _ctrl.AccountAuth.UpsertAddressBookEntryAsync(
                                    d.Id, alias, group, tags: existing?.Tags, notes: existing?.Notes ?? "", favorite: !isFav);
                                if (res is null) throw new InvalidOperationException("服务端拒绝更新地址簿收藏。");
                                await _ctrl.SyncAccountDevicesAsync();
                                DispatcherQueue.TryEnqueue(RefreshAll);
                            }
                            catch (Exception ex)
                            {
                                DispatcherQueue.TryEnqueue(() => _ = UiFactory.ShowMessageAsync(Content.XamlRoot, "收藏失败", ex.Message, AppStrings.T("action.ok")));
                            }
                        });
                    } : null,
                    onEditAddressBook: _ctrl.AccountAuth.IsSignedIn ? d => _ = EditAddressBookDialogAsync(d) : null,
                    onRevokeAccountDevice: _ctrl.AccountAuth.IsSignedIn ? d =>
                    {
                        _ = Task.Run(async () =>
                        {
                            try
                            {
                                bool ok = await _ctrl.RevokeAccountDeviceAsync(d.Id);
                                if (ok)
                                {
                                    DispatcherQueue.TryEnqueue(() => { _selectedDeviceId = AppShellController.LocalSelfId; RefreshAll(); });
                                }
                                else
                                {
                                    DispatcherQueue.TryEnqueue(() => _ = UiFactory.ShowMessageAsync(Content.XamlRoot, "吊销失败", "服务端拒绝吊销该设备（仅账号自有设备可吊销）。", AppStrings.T("action.ok")));
                                }
                            }
                            catch (Exception ex)
                            {
                                DispatcherQueue.TryEnqueue(() => _ = UiFactory.ShowMessageAsync(Content.XamlRoot, "吊销失败", ex.Message, AppStrings.T("action.ok")));
                            }
                        });
                    } : null,
                    onFileTransfer: d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Files),
                    onTerminal: d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Terminal),
                    onPortForward: d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Ports),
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
                    allOwned,
                    pairedSet,
                    d => SelectDevice(d.Id),
                    (d, p) => _ = ConnectDeviceAsync(d, p),
                    d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Files),
                    d => _ = OpenSidecarToolForDeviceAsync(d, SidecarTool.Terminal)));
                break;

            case RouteKind.RemoteAssist:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("nav.remote_assist"), 16));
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
                    _ctrl.AccountAuth, _ctrl.Diagnostics,
                    tab => { _settingsTab = tab; RenderStage(); },
                    prefs => _ = SavePreferencesAsync(prefs),
                    async clean => { var r = await _ctrl.RunSystemFixAsync(clean); RefreshAll(); return r; },
                    () => _ = RefreshSystemAsync(),
                    async (url, user, password, invite, register, totp) =>
                    {
                        var result = await _ctrl.AccountAuthAsync(url, user, password, invite, register, totp);
                        if (result.Ok) RefreshAll();
                        return result;
                    },
                    async () =>
                    {
                        bool serverRevoked = await _ctrl.AccountAuth.LogoutAsync();
                        _ctrl.ServerOwned.Clear();
                        _ctrl.SharedDevices.Clear();
                        RefreshAll();
                        if (!serverRevoked)
                            await UiFactory.ShowMessageAsync(Content.XamlRoot, "已退出本机账号", "服务器未确认吊销刷新令牌。");
                    },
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

    private Task ConnectDeviceAsync(DeviceItem device, SharePermission permission)
    {
        if (_activeSession?.Device.Id == device.Id && _streamWindow is { } live)
        {
            live.SetViewOnly(permission == SharePermission.ViewOnly);
            live.Activate();
            return Task.CompletedTask;
        }
        return MainWindowDialogs.ConnectDeviceAsync(Content.XamlRoot, _ctrl, device, permission, RefreshAll, OpenStreamWindow);
    }

    private void OpenStreamWindow(DeviceItem device, SharePermission permission)
    {
        if (_closed) return;
        DisconnectActiveSession();
        var settings = _ctrl.CurrentStreamSettings();
        string sid = device.LanDirectSessionId ?? Guid.NewGuid().ToString("N");
        _activeSession = new ActiveStreamSession { Id = sid, Device = device, Settings = settings, EffectivePermission = permission, NegotiatedRoute = ConnectionRoute.L1DirectUdp };
        _ctrl.RustCore.BeginLocalSession(device.Id, sid, ConnectionRoute.L1DirectUdp, settings, Math.Max(1280, _ctrl.GpuReport.PrimaryDisplay.Width), Math.Max(720, _ctrl.GpuReport.PrimaryDisplay.Height));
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
            _ctrl,
            _ctrl.Store,
            _ctrl.AccountAuth,
            _ctrl.State.Preferences.ForceRelay);
        _streamWindow = window;
        window.Activate();
        RebuildSidebar();
        RenderStage();
    }

    private void DisconnectActiveSession()
    {
        if (_closed) return;
        if (_activeSession is { } s) { _ctrl.RustCore.Disconnect(s.Id); _activeSession = null; }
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
    private async Task EditAddressBookDialogAsync(DeviceItem d)
    {
        try
        {
            bool isFav = d.DisplayName.StartsWith("★ ", StringComparison.Ordinal);
            string fallbackAlias = isFav ? d.DisplayName[2..] : d.DisplayName;
            var entries = await _ctrl.AccountAuth.ListAddressBookAsync();
            var existing = entries.FirstOrDefault(e => string.Equals(e.DeviceId, d.Id, StringComparison.Ordinal));
            var aliasBox = new TextBox
            {
                Header = AppStrings.IsEnglish ? "Device Alias" : "设备别名",
                Text = !string.IsNullOrWhiteSpace(existing?.Alias) ? existing.Alias : fallbackAlias,
            };
            var groupBox = new TextBox
            {
                Header = AppStrings.IsEnglish ? "Group Name" : "所属分组",
                Text = existing?.GroupName ?? "",
            };
            var panel = new StackPanel { Spacing = 10 };
            panel.Children.Add(aliasBox);
            panel.Children.Add(groupBox);
            var dlg = new ContentDialog
            {
                XamlRoot = Content.XamlRoot,
                Title = AppStrings.IsEnglish ? "Edit Address Book Entry" : "编辑地址簿备注与分组",
                Content = panel,
                PrimaryButtonText = AppStrings.T("action.save"),
                CloseButtonText = AppStrings.T("action.cancel"),
                DefaultButton = ContentDialogButton.Primary,
            };
            if (await dlg.ShowAsync() != ContentDialogResult.Primary) return;
            var res = await _ctrl.AccountAuth.UpsertAddressBookEntryAsync(
                d.Id,
                aliasBox.Text.Trim(),
                groupBox.Text.Trim(),
                tags: existing?.Tags,
                notes: existing?.Notes ?? "",
                favorite: existing?.Favorite ?? isFav);
            if (res is null) throw new InvalidOperationException("服务端拒绝更新地址簿条目。");
            await _ctrl.SyncAccountDevicesAsync();
            RefreshAll();
        }
        catch (Exception ex)
        {
            await UiFactory.ShowMessageAsync(Content.XamlRoot, "更新地址簿失败", ex.Message, AppStrings.T("action.ok"));
        }
    }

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
        try
        {
            await _ctrl.SyncAccountDevicesAsync();
            await RefreshSystemAsync();
        }
        catch (Exception ex)
        {
            await UiFactory.ShowMessageAsync(Content.XamlRoot, "同步设备失败", ex.Message, AppStrings.T("action.ok"));
        }
    }
}
