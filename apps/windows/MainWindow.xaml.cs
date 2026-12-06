// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin WinUI 3 navigation container & lifecycle shell (strictly <= 200 lines per AGENTS.md Rule 1).

using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Views;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics;
using WinRT.Interop;

namespace KenFutRemote.WinUI;

public sealed partial class MainWindow : Window
{
    private const int DWMWA_USE_IMMERSIVE_DARK_MODE = 20;
    [DllImport("dwmapi.dll")] private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int val, int size);

    private enum RouteKind { DeviceDetail, DirectDevices, AllDevices, RemoteAssist, Settings }

    private readonly AppShellController _ctrl = new();
    private RouteKind _route = RouteKind.DeviceDetail;
    private string _selectedDeviceId = AppShellController.LocalSelfId;
    private int _settingsTab;
    private bool _ownedExpanded = true, _sharedExpanded = true, _assistExpanded = true;
    private ActiveStreamSession? _activeSession;
    private StreamSessionWindow? _streamWindow;

    public MainWindow()
    {
        InitializeComponent();
        ConfigureWindowChrome();
        RefreshAll();
        Closed += (_, _) => { _streamWindow?.Close(); _streamWindow = null; _ctrl.Dispose(); };
    }

    private void ConfigureWindowChrome()
    {
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(HeaderDragSpacer);
        AppWindow.Resize(new SizeInt32(1140, 720));
        string ico = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (File.Exists(ico)) AppWindow.SetIcon(ico);
        string logo = Path.Combine(AppContext.BaseDirectory, "Assets", "logo.svg");
        if (File.Exists(logo)) BrandLogoImage.Source = new SvgImageSource(new Uri(logo));
        int dark = 1;
        DwmSetWindowAttribute(WindowNative.GetWindowHandle(this), DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));
        if (AppWindow.TitleBar is { } tb)
        {
            tb.ButtonBackgroundColor = tb.ButtonInactiveBackgroundColor = Windows.UI.Color.FromArgb(0, 0, 0, 0);
            tb.ButtonForegroundColor = Windows.UI.Color.FromArgb(255, 220, 220, 225);
        }
    }

    private void RefreshAll()
    {
        _ctrl.RefreshState();
        OwnedSectionTitle.Text = AppStrings.T("nav.my_devices");
        SharedSectionTitle.Text = AppStrings.T("nav.shared_devices");
        AssistSectionTitle.Text = AppStrings.T("nav.remote_assist");
        RebuildSidebar();
        RenderStage();
    }

    private void RebuildSidebar()
    {
        SidebarHostStatusHost.Children.Clear();
        bool hostActive = _ctrl.UnifiedHost.IsRunning && (_ctrl.State.Preferences.AllowRemoteAssist || _ctrl.State.Preferences.AllowUnattendedPaired);
        SidebarHostStatusHost.Children.Add(SidebarRenderer.BuildHostStatusCard(
            hostActive,
            _activeSession?.Device.DisplayName,
            () =>
            {
                if (_activeSession is not null) _streamWindow?.Activate();
                else Navigate(RouteKind.RemoteAssist);
            }));

        OwnedDevicesPanel.Children.Clear();
        if (_ownedExpanded)
        {
            foreach (var d in _ctrl.BuildOwnedDevices())
                OwnedDevicesPanel.Children.Add(SidebarRenderer.NavButton(d.DisplayName, "\uE7F4", _route == RouteKind.DeviceDetail && _selectedDeviceId == d.Id, true, () => SelectDevice(d.Id)));
            OwnedDevicesPanel.Children.Add(SidebarRenderer.NavButton(AppStrings.T("nav.add_direct"), "\uE710", _route == RouteKind.DirectDevices, false, () => Navigate(RouteKind.DirectDevices)));
            OwnedDevicesPanel.Children.Add(SidebarRenderer.NavButton(AppStrings.T("nav.all_devices"), "\uF0E2", _route == RouteKind.AllDevices, false, () => Navigate(RouteKind.AllDevices)));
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
            AssistPanel.Children.Add(SidebarRenderer.NavButton(AppStrings.T("nav.start_assist"), "\uE710", _route == RouteKind.RemoteAssist, false, () => Navigate(RouteKind.RemoteAssist)));
            AssistPanel.Children.Add(SidebarRenderer.NavButton(AppStrings.T("nav.settings"), "\uE713", _route == RouteKind.Settings, false, () => Navigate(RouteKind.Settings)));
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
                HeaderLeftHost.Children.Add(UiFactory.Pill(AppStrings.T("status.online"), UiFactory.Brush(0x14, 0x53, 0x2D), UiFactory.Brush(0x86, 0xEF, 0xAC)));
                HeaderLeftHost.Children.Add(UiFactory.Title(dev.DisplayName, 16));
                bool paired = dev.ObservedAddress is not null && _ctrl.State.SavedHosts.Any(h => h.Endpoint == dev.ObservedAddress && h.Paired);
                MainStageHost.Children.Add(DeviceStageView.BuildDetail(
                    dev, _activeSession?.Device.Id == dev.Id ? _activeSession : null, _ctrl.CurrentStreamSettings(), paired, dev.Id == AppShellController.LocalSelfId, banner,
                    (d, p) => _ = MainWindowDialogs.ConnectDeviceAsync(Content.XamlRoot, _ctrl, d, p, RefreshAll, OpenStreamWindow),
                    () => _streamWindow?.Activate(), DisconnectActiveSession,
                    d => { if (d.ObservedAddress is not null) _ctrl.Store.RemoveHost(d.ObservedAddress); _selectedDeviceId = AppShellController.LocalSelfId; RefreshAll(); },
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
                    onFileTransfer: d => _ = OpenSidecarToolForDeviceAsync(d, openTerminal: false),
                    onTerminal: d => _ = OpenSidecarToolForDeviceAsync(d, openTerminal: true)));
                break;

            case RouteKind.DirectDevices:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("direct.title"), 16));
                MainStageHost.Children.Add(DirectDevicesView.Build(_ctrl.State, banner,
                    async (ep, code, alias) => { var r = await _ctrl.PairAndSaveHostAsync(ep, code, alias); RefreshAll(); return r; },
                    h => { SelectDevice(h.Id); var item = _ctrl.BuildOwnedDevices().FirstOrDefault(d => d.Id == h.Id); if (item is not null) _ = MainWindowDialogs.ConnectDeviceAsync(Content.XamlRoot, _ctrl, item, SharePermission.Control, RefreshAll, OpenStreamWindow); },
                    ep => { _ctrl.Store.RemoveHost(ep); RefreshAll(); },
                    pub => { if (!_ctrl.Store.RevokePairedClient(pub)) _ = UiFactory.ShowMessageAsync(Content.XamlRoot, "撤销失败", "无法写入状态文件，请重试。", AppStrings.T("action.ok")); RefreshAll(); }));
                break;

            case RouteKind.AllDevices:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("nav.all_devices"), 16));
                var pairedSet = _ctrl.State.SavedHosts.Where(h => h.Paired).Select(h => h.Endpoint).ToHashSet(StringComparer.OrdinalIgnoreCase);
                MainStageHost.Children.Add(DeviceStageView.BuildAllDevices(
                    allOwned,
                    pairedSet,
                    d => SelectDevice(d.Id),
                    (d, p) => _ = MainWindowDialogs.ConnectDeviceAsync(Content.XamlRoot, _ctrl, d, p, RefreshAll, OpenStreamWindow),
                    d => _ = OpenSidecarToolForDeviceAsync(d, openTerminal: false),
                    d => _ = OpenSidecarToolForDeviceAsync(d, openTerminal: true)));
                break;

            case RouteKind.RemoteAssist:
                HeaderLeftHost.Children.Add(UiFactory.Title(AppStrings.T("nav.remote_assist"), 16));
                MainStageHost.Children.Add(RemoteAssistView.Build(
                    _ctrl.State, $"{AppShellController.DetectLocalLanIp()}:52888", _ctrl.UnifiedHost.IsRunning, _ctrl.UnifiedHost.LastError,
                    _ctrl.TempAssistCode, _ctrl.ShowAssistCode, banner,
                    on => { _ctrl.State.Preferences.AllowRemoteAssist = on; _ctrl.SavePreferences(_ctrl.State.Preferences); RefreshAll(); },
                    on => { _ctrl.State.Preferences.AllowUnattendedPaired = on; _ctrl.SavePreferences(_ctrl.State.Preferences); RefreshAll(); },
                    () => { _ctrl.ShowAssistCode = !_ctrl.ShowAssistCode; RenderStage(); },
                    () => { _ctrl.RotateTempCode(); RenderStage(); },
                    pol => { _ctrl.State.Preferences.AssistCodePolicy = pol; _ctrl.SavePreferences(_ctrl.State.Preferences); RefreshAll(); },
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
                    prefs => { _ctrl.SavePreferences(prefs); RefreshAll(); },
                    async clean => { var r = await _ctrl.RunSystemFixAsync(clean); RefreshAll(); return r; },
                    () => { _ctrl.SystemSetup.RefreshFast(); _ctrl.StartHostIfStopped(); RefreshAll(); },
                    async (u, n, p, i, reg, totp) => { var r = await _ctrl.AccountAuthAsync(u, n, p, i, reg, totp); RefreshAll(); return r; },
                    async () => { await _ctrl.AccountAuth.LogoutAsync(); _ctrl.ServerOwned.Clear(); _ctrl.SharedDevices.Clear(); RefreshAll(); },
                    () => Task.FromResult(_ctrl.Diagnostics.ExportDiagnosticBundle(_ctrl.GpuReport, _ctrl.RustCore))));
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
        mask =>
        {
            ushort revoked = _ctrl.UnifiedHost.SetPermissions(mask);
            RenderStage();
            return revoked;
        },
        fps =>
        {
            _ctrl.UnifiedHost.StaticFps = fps;
            _ctrl.State.Preferences.StaticFps = fps;
            _ctrl.SavePreferences(_ctrl.State.Preferences);
            RefreshAll();
        });

    private void OpenStreamWindow(DeviceItem device, SharePermission permission)
    {
        DisconnectActiveSession();
        var settings = _ctrl.CurrentStreamSettings();
        string sid = device.LanDirectSessionId ?? Guid.NewGuid().ToString("N");
        _activeSession = new ActiveStreamSession { Id = sid, Device = device, Settings = settings, EffectivePermission = permission, NegotiatedRoute = ConnectionRoute.L1DirectUdp };
        _ctrl.RustCore.BeginLocalSession(device.Id, sid, ConnectionRoute.L1DirectUdp, settings, Math.Max(1280, _ctrl.GpuReport.PrimaryDisplay.Width), Math.Max(720, _ctrl.GpuReport.PrimaryDisplay.Height));
        _streamWindow = new StreamSessionWindow(
            _activeSession,
            _ctrl.GpuReport.AllowTearingDirectFlipReady,
            _ctrl.GpuReport.PrimaryDisplay.RefreshHz,
            _ctrl.RustCore,
            _ctrl.ClientPolicy,
            _ctrl.Diagnostics,
            _ => DispatcherQueue.TryEnqueue(DisconnectActiveSession),
            _ctrl.Store,
            _ctrl.AccountAuth,
            _ctrl.State.Preferences.ForceRelay);
        _streamWindow.Activate();
        RenderStage();
    }

    private void DisconnectActiveSession()
    {
        if (_activeSession is { } s) { _ctrl.RustCore.Disconnect(s.Id); _activeSession = null; }
        if (_streamWindow is { } w) { _streamWindow = null; try { w.Close(); } catch { } }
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

    private async Task OpenSidecarToolForDeviceAsync(DeviceItem d, bool openTerminal)
    {
        bool isLocal = string.Equals(d.Id, AppShellController.LocalSelfId, StringComparison.Ordinal);
        SidecarSessionContext? ctx = null;
        if (!isLocal)
        {
            if (_activeSession is not null
                && string.Equals(_activeSession.Device.Id, d.Id, StringComparison.Ordinal)
                && !string.IsNullOrWhiteSpace(_activeSession.Device.ObservedAddress)
                && !string.IsNullOrWhiteSpace(_activeSession.Device.LanDirectSpkiPin)
                && !string.IsNullOrWhiteSpace(_activeSession.Device.LanDirectSessionId))
            {
                ctx = new SidecarSessionContext(
                    _activeSession.Device.ObservedAddress,
                    _activeSession.Device.LanDirectSpkiPin,
                    _activeSession.Device.LanDirectSessionId);
            }
            else if (!string.IsNullOrWhiteSpace(d.ObservedAddress))
            {
                var res = await _ctrl.Store.DirectConnectAsync(d.ObservedAddress, null, false, Environment.MachineName);
                if (!res.Ok || !res.Accepted || string.IsNullOrWhiteSpace(res.SessionId) || string.IsNullOrWhiteSpace(res.SpkiSha256Hex))
                {
                    await UiFactory.ShowMessageAsync(
                        Content.XamlRoot,
                        openTerminal ? "无法打开远程终端" : "无法打开双栏文件管理",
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
                    openTerminal ? "无法打开远程终端" : "无法打开双栏文件管理",
                    "该设备尚无可用的直连地址，请先完成直连配对后再使用。",
                    AppStrings.T("action.ok"));
                return;
            }
        }
        var win = openTerminal
            ? new Window { Title = $"远程终端 · {d.DisplayName}", Content = new TerminalSessionView(d.DisplayName, ctx) }
            : new Window { Title = $"双栏文件管理 · {d.DisplayName}", Content = new FileTransferSplitView(d.DisplayName, ctx, isLocal) };
        win.AppWindow.Resize(new SizeInt32(openTerminal ? 820 : 960, openTerminal ? 540 : 620));
        win.Activate();
    }

    private async void OnSyncClick(object sender, RoutedEventArgs e) { AppShellController.InvalidateLanIpCache(); try { await _ctrl.SyncAccountDevicesAsync(); } catch { } _ctrl.SystemSetup.RefreshFast(); _ctrl.StartHostIfStopped(); RefreshAll(); }
}
