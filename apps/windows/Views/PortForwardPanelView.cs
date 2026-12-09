// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Independent WinUI 3 TCP port forwarding panel backed by `:52888` `kfr-portfwd-v1`.

using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.Threading.Tasks;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

public sealed class PortForwardPanelView : Grid, IDisposable
{
    private const ushort ForbiddenAdminPort = 47990;
    private readonly SidecarSessionContext? _remoteCtx;
    private readonly ObservableCollection<UIElement> _rules = new();
    private readonly Dictionary<IntPtr, RuleRow> _activeRules = new();
    private readonly DispatcherTimer _statusTimer;
    private readonly TextBox _localBindBox;
    private readonly TextBox _remoteHostBox;
    private readonly TextBox _remotePortBox;
    private readonly TextBlock _hintText;
    private bool _disposed;

    public PortForwardPanelView(string deviceName, SidecarSessionContext? remoteCtx, Action? restoreVideoFocus = null)
    {
        _remoteCtx = remoteCtx;
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var header = new TextBlock
        {
            Text = $"TCP 端口映射 · {deviceName}",
            FontSize = 14,
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
            Margin = new Thickness(12, 10, 12, 8),
        };
        SetRow(header, 0);
        Children.Add(header);

        var bar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Margin = new Thickness(12, 0, 12, 8) };
        _localBindBox = new TextBox { Text = "127.0.0.1:8080", Width = 150 };
        _remoteHostBox = new TextBox { Text = "127.0.0.1", Width = 130 };
        _remotePortBox = new TextBox { Text = "80", Width = 80 };
        var startBtn = new Button { Content = "启动映射" };
        UiFactory.KeepVideoFocus(startBtn, restoreVideoFocus);
        startBtn.Click += OnStartRuleClick;
        _hintText = new TextBlock { VerticalAlignment = VerticalAlignment.Center, FontSize = 12 };
        bar.Children.Add(_localBindBox);
        bar.Children.Add(_remoteHostBox);
        bar.Children.Add(_remotePortBox);
        bar.Children.Add(startBtn);
        bar.Children.Add(_hintText);
        SetRow(bar, 1);
        Children.Add(bar);

        var list = new ListView { ItemsSource = _rules, Margin = new Thickness(12, 0, 12, 12) };
        SetRow(list, 2);
        Children.Add(list);

        _statusTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        _statusTimer.Tick += (_, _) => PollTrafficCounters();
        _statusTimer.Start();

        Unloaded += (_, _) => Dispose();
    }

    private void PollTrafficCounters()
    {
        foreach (var (handle, row) in _activeRules)
        {
            var st = KfrSidecarClient.GetPortForwardStatus(handle);
            row.Update(st);
        }
    }

    private async void OnStartRuleClick(object sender, RoutedEventArgs e)
    {
        if (!ushort.TryParse(_remotePortBox.Text.Trim(), out ushort port) || port == 0)
        {
            _hintText.Text = "请输入有效端口号 (1-65535)";
            return;
        }
        if (port == ForbiddenAdminPort)
        {
            _hintText.Text = "安全策略已拦截管理端口 :47990";
            return;
        }
        if (_remoteCtx is null)
        {
            _hintText.Text = "缺少远端会话凭据，无法启动转发";
            return;
        }
        string localBind = _localBindBox.Text.Trim();
        string remoteHost = _remoteHostBox.Text.Trim();
        string ruleId = $"fwd-{port}-{Guid.NewGuid().ToString("N")[..4]}";
        _hintText.Text = "正在启动转发监听…";
        IntPtr handle = await Task.Run(() =>
            KfrSidecarClient.StartPortForward(_remoteCtx, ruleId, localBind, remoteHost, port));
        if (handle == IntPtr.Zero)
        {
            _hintText.Text = "启动端口转发失败（请检查端口占用或远端权限）";
            return;
        }
        if (_disposed)
        {
            await Task.Run(() => KfrSidecarClient.StopPortForward(handle));
            return;
        }
        var row = new RuleRow($"{localBind} → {remoteHost}:{port}");
        _activeRules.Add(handle, row);
        _rules.Add(row);
        row.Update(KfrSidecarClient.GetPortForwardStatus(handle));
        _hintText.Text = $"已启动 {localBind} -> {remoteHost}:{port}";
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _statusTimer.Stop();
        var toStop = _activeRules.Keys.ToArray();
        _activeRules.Clear();
        _ = Task.Run(() =>
        {
            foreach (var h in toStop)
            {
                if (h != IntPtr.Zero) KfrSidecarClient.StopPortForward(h);
            }
        });
    }

    private sealed class RuleRow : StackPanel
    {
        private readonly TextBlock _traffic = UiFactory.Caption("");
        private readonly TextBlock _state = UiFactory.Caption("");
        private readonly Microsoft.UI.Xaml.Shapes.Ellipse _dot = UiFactory.StatusDot(false);

        public RuleRow(string route)
        {
            Orientation = Microsoft.UI.Xaml.Controls.Orientation.Horizontal;
            Spacing = 8;
            Children.Add(_dot);
            Children.Add(UiFactory.Icon("\uE8AB"));
            Children.Add(_state);
            Children.Add(UiFactory.Caption(route));
            Children.Add(_traffic);
        }

        public void Update(SidecarPortForwardStatusDto? status)
        {
            bool active = status is { Active: true };
            _dot.Fill = active ? UiFactory.SuccessGreen : UiFactory.MutedText;
            _state.Text = status is null ? "状态不可用" : active ? "运行中" : status.Error ?? "已停止";
            _traffic.Text = status is null ? "" : $"TX {status.BytesTx} B / RX {status.BytesRx} B";
        }
    }
}
