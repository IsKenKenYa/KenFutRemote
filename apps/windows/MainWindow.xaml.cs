// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin WinUI 3 navigation container & lifecycle shell (strictly <= 200 lines per AGENTS.md Rule 1).

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Views;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics;

namespace KenFutRemote.WinUI;

public sealed partial class MainWindow : Window
{
    private enum RouteKind { DeviceDetail, AllDevices, RemoteAssist, Settings }
    private readonly Dictionary<uint, InfoBar> _incoming = [];
    private readonly HashSet<StreamSessionWindow> _sessions = [];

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
        ShellRoot.Loaded += async (_, _) => await RefreshRustDeskPeersAsync(showError: true);
        AppWindow.Closing += async (_, args) =>
        {
            if (_allowClose) return;
            args.Cancel = true;
            if (_closed) return;
            _closed = true;
            _ctrl.RustDesk.EventReceived -= OnRustDeskEvent;
            _streamWindow = null;
            var windows = _sessions.ToArray();
            try
            {
                await Task.WhenAll(windows.Select(window => window.RequestCloseAsync()));
                await Task.Run(_ctrl.Dispose);
            }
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
        RebuildSidebar();
        RenderStage();
    }

    private void RebuildSidebar()
    {
        SidebarHostStatusHost.Children.Clear();
        if (_activeSession is not null)
        {
            SidebarHostStatusHost.Children.Add(SidebarRenderer.BuildSessionCard(
                _activeSession.Device, () => _streamWindow?.Activate()));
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
        }

        SharedDevicesPanel.Children.Clear();

        AssistPanel.Children.Clear();
        if (_assistExpanded)
        {
            AssistPanel.Children.Add(SidebarRenderer.NavButton("远程协助", "\uE710", _route == RouteKind.RemoteAssist, null, () => Navigate(RouteKind.RemoteAssist)));
            AssistPanel.Children.Add(SidebarRenderer.NavButton("设置", "\uE713", _route == RouteKind.Settings, null, () => Navigate(RouteKind.Settings)));
        }
    }

    private void RenderStage()
    {
        HeaderLeftHost.Children.Clear();
        MainStageHost.Children.Clear();
        switch (_route)
        {
            case RouteKind.DeviceDetail:
                var device = _ctrl.RustDeskPeers.FirstOrDefault(item => item.Id == _selectedDeviceId) ?? _ctrl.LocalDeviceItem;
                bool local = device.Id == AppShellController.LocalSelfId;
                HeaderLeftHost.Children.Add(KfrIcons.PlatformBadge(device.Platform, 28));
                HeaderLeftHost.Children.Add(UiFactory.Title(device.DisplayName, 16));
                if (!local) HeaderLeftHost.Children.Add(UiFactory.Status(device.IsOnline));
                MainStageHost.Children.Add(DeviceStageView.BuildDetail(
                    device, _activeSession?.Device.Id == device.Id ? _activeSession : null, local,
                    (item, mode) => _ = ConnectDeviceAsync(item, mode),
                    () => _streamWindow?.Activate(), DisconnectActiveSession,
                    item => _ = ChangeRustDeskPeerAsync("remove_peer", new { id = item.Id }),
                    item => _ = ChangeRustDeskPeerAsync("set_peer_favorite",
                        new { id = item.Id, favorite = !item.DisplayName.StartsWith("★ ", StringComparison.Ordinal) }),
                    item => _ = EditRustDeskAliasAsync(item)));
                break;
            case RouteKind.AllDevices:
                HeaderLeftHost.Children.Add(UiFactory.Title("全部设备", 16));
                MainStageHost.Children.Add(DeviceStageView.BuildAllDevices(
                    _ctrl.RustDeskPeers.Prepend(_ctrl.LocalDeviceItem), SelectDevice,
                    (item, mode) => _ = ConnectDeviceAsync(item, mode)));
                break;
            case RouteKind.RemoteAssist:
                HeaderLeftHost.Children.Add(UiFactory.Title("远程协助", 16));
                MainStageHost.Children.Add(RemoteAssistView.BuildRustDesk(_ctrl.RustDesk, (id, password, platform, viewOnly) =>
                {
                    var peer = _ctrl.RustDeskPeers.FirstOrDefault(item => item.Id == id) ??
                        new DeviceItem { Id = id, DisplayName = id, Platform = platform };
                    OpenSession(_ctrl.CreateSession(peer, password,
                        viewOnly ? KfrRdSessionMode.ViewOnly : KfrRdSessionMode.Control));
                }));
                break;
            case RouteKind.Settings:
                HeaderLeftHost.Children.Add(UiFactory.Title("设置", 16));
                MainStageHost.Children.Add(SettingsView.Build(_settingsTab, _ctrl,
                    tab => { _settingsTab = tab; RenderStage(); }));
                break;
        }
    }

    private async Task ConnectDeviceAsync(DeviceItem device, KfrRdSessionMode mode)
    {
        if (device.Id == AppShellController.LocalSelfId)
        {
            if (_activeSession?.Device.Id == device.Id) _streamWindow?.Activate();
            else OpenSession(_ctrl.CreateLocalPreview());
            return;
        }
        if (_activeSession is { RdTarget: { } target } active && active.Device.Id == device.Id &&
            _streamWindow is { } live &&
            (mode == KfrRdSessionMode.ViewOnly || (mode == KfrRdSessionMode.Control && target.Mode == KfrRdSessionMode.Control)))
        {
            live.SetViewOnly(mode == KfrRdSessionMode.ViewOnly);
            live.Activate();
            return;
        }
        if (!string.IsNullOrWhiteSpace(_ctrl.RustDesk.AccountName))
        {
            OpenSession(_ctrl.CreateSession(device, "", mode));
            return;
        }
        var password = new PasswordBox { Header = "设备密码" };
        var dialog = new ContentDialog
        {
            XamlRoot = ShellRoot.XamlRoot, Title = device.DisplayName, Content = password,
            PrimaryButtonText = "连接", CloseButtonText = "取消",
        };
        if (await dialog.ShowAsync() == ContentDialogResult.Primary)
            OpenSession(_ctrl.CreateSession(device, password.Password, mode));
    }

    private void OpenSession(ActiveStreamSession session)
    {
        if (_closed) return;
        bool tool = session.RdTarget?.Mode is KfrRdSessionMode.FileTransfer or KfrRdSessionMode.Terminal;
        if (!tool) DisconnectActiveSession();
        var window = new StreamSessionWindow(session, _ctrl, OnSessionClosed, OpenToolSession);
        _sessions.Add(window);
        if (!tool)
        {
            _streamWindow = window;
            _activeSession = session;
            RefreshAll();
        }
        window.Activate();
    }

    private void OpenToolSession(DeviceItem device, KfrRdSessionMode mode) => _ = ConnectDeviceAsync(device, mode);

    private void OnSessionClosed(StreamSessionWindow window)
    {
        _sessions.Remove(window);
        if (!ReferenceEquals(_streamWindow, window)) return;
        _streamWindow = null;
        _activeSession = null;
        RefreshAll();
    }

    private void DisconnectActiveSession()
    {
        var window = _streamWindow;
        _streamWindow = null;
        _activeSession = null;
        if (window is not null) _ = window.RequestCloseAsync();
        RefreshAll();
    }

    private void SelectDevice(string id) { _route = RouteKind.DeviceDetail; _selectedDeviceId = id; RefreshAll(); }
    private void Navigate(RouteKind route) { _route = route; RefreshAll(); }
    private void OnToggleOwnedSection(object sender, RoutedEventArgs e) { _ownedExpanded = !_ownedExpanded; OwnedChevron.Glyph = _ownedExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnToggleSharedSection(object sender, RoutedEventArgs e) { _sharedExpanded = !_sharedExpanded; SharedChevron.Glyph = _sharedExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnToggleAssistSection(object sender, RoutedEventArgs e) { _assistExpanded = !_assistExpanded; AssistChevron.Glyph = _assistExpanded ? "\uE70E" : "\uE70D"; RebuildSidebar(); }
    private void OnAllDevicesClick(object sender, RoutedEventArgs e) => Navigate(RouteKind.AllDevices);
    private void OnGpuDiagnosticsClick(object sender, RoutedEventArgs e) { _settingsTab = 3; Navigate(RouteKind.Settings); }
    private void OnSettingsClick(object sender, RoutedEventArgs e) => Navigate(RouteKind.Settings);
    private async void OnSyncClick(object sender, RoutedEventArgs e) => await RefreshRustDeskPeersAsync(showError: true);

    private void OnRustDeskEvent(KfrRdEvent message)
    {
        if (message.Type == "peers_changed")
            DispatcherQueue.TryEnqueue(async () => await RefreshRustDeskPeersAsync(showError: false));
        if (message.ConnectionId is { } id && message.Type is "incoming_request" or "incoming_connected" or "incoming_closed")
            DispatcherQueue.TryEnqueue(() => UpdateIncoming(id, message));
    }

    private void UpdateIncoming(uint id, KfrRdEvent message)
    {
        if (_closed) return;
        if (message.Type == "incoming_request" &&
            (message.Authorized != false || _incoming.ContainsKey(id))) return;

        RemoveIncoming(id);
        if (message.Type == "incoming_closed") return;

        bool connected = message.Type == "incoming_connected";
        string identity = $"主控 ID：{message.PeerId}";
        if (!string.IsNullOrWhiteSpace(message.Name)) identity = $"{message.Name}　{identity}";
        if (!string.IsNullOrWhiteSpace(message.Ip)) identity += $"　IP：{message.Ip}";
        var feedback = UiFactory.Caption("");
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var banner = new InfoBar
        {
            IsOpen = true, IsClosable = false,
            Severity = connected ? InfoBarSeverity.Error : InfoBarSeverity.Warning,
            Title = connected ? "本机被控中" : "收到远程控制请求",
            Message = identity,
            Content = new StackPanel { Spacing = 4, Children = { actions, feedback } },
        };

        async Task SendAsync(Action<uint> command, string pending, bool removeWhenSent = false)
        {
            foreach (Button button in actions.Children) button.IsEnabled = false;
            feedback.Text = "正在处理…";
            try
            {
                await Task.Run(() => command(id));
                if (_incoming.GetValueOrDefault(id) != banner) return;
                if (removeWhenSent) RemoveIncoming(id);
                else feedback.Text = pending;
            }
            catch (KfrRdBridgeException error)
            {
                if (_incoming.GetValueOrDefault(id) != banner) return;
                feedback.Text = error.Message;
                foreach (Button button in actions.Children) button.IsEnabled = true;
            }
        }

        if (connected)
            actions.Children.Add(UiFactory.SecondaryButton("立即断开",
                async (_, _) => await SendAsync(_ctrl.RustDesk.DisconnectIncoming, "等待连接关闭…"), UiFactory.DangerRed));
        else
        {
            actions.Children.Add(UiFactory.PrimaryButton("接受", async (_, _) => await SendAsync(_ctrl.RustDesk.AcceptIncoming, "等待远端连接…")));
            actions.Children.Add(UiFactory.SecondaryButton("拒绝", async (_, _) => await SendAsync(_ctrl.RustDesk.RejectIncoming, "", removeWhenSent: true)));
        }
        _incoming.Add(id, banner);
        IncomingStatusHost.Children.Add(banner);
    }

    private void RemoveIncoming(uint id)
    {
        if (_incoming.Remove(id, out var banner)) IncomingStatusHost.Children.Remove(banner);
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
                await UiFactory.ShowMessageAsync(Content.XamlRoot, "同步设备失败", error.Message);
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
