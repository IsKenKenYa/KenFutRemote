// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Independent WinUI 3 TCP port forwarding panel with :47990 admin-port guardrail.

using System;
using System.Collections.ObjectModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

public sealed class PortForwardPanelView : Grid
{
    private const ushort ForbiddenAdminPort = 47990;
    private readonly ObservableCollection<string> _rules = new();
    private readonly TextBox _localBindBox;
    private readonly TextBox _remoteHostBox;
    private readonly TextBox _remotePortBox;
    private readonly TextBlock _hintText;

    public PortForwardPanelView(string deviceName)
    {
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        var header = new TextBlock
        {
            Text = $"TCP 端口映射 · {deviceName}（单端口 :52888 复用，自动拦截 :47990）",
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
        var addBtn = new Button { Content = "添加规则" };
        addBtn.Click += OnAddRuleClick;
        _hintText = new TextBlock { VerticalAlignment = VerticalAlignment.Center, FontSize = 12 };
        bar.Children.Add(_localBindBox);
        bar.Children.Add(_remoteHostBox);
        bar.Children.Add(_remotePortBox);
        bar.Children.Add(addBtn);
        bar.Children.Add(_hintText);
        SetRow(bar, 1);
        Children.Add(bar);

        _rules.Add("ssh-default · 127.0.0.1:2222 → 127.0.0.1:22");
        var list = new ListView { ItemsSource = _rules, Margin = new Thickness(12, 0, 12, 12) };
        SetRow(list, 2);
        Children.Add(list);
    }

    private void OnAddRuleClick(object sender, RoutedEventArgs e)
    {
        _hintText.Text = string.Empty;
        if (!ushort.TryParse(_remotePortBox.Text.Trim(), out ushort port) || port == 0)
        {
            _hintText.Text = "请输入有效端口号 (1-65535)。";
            return;
        }
        if (port == ForbiddenAdminPort)
        {
            _hintText.Text = "安全策略已拦截管理端口 :47990，禁止转发。";
            return;
        }
        _rules.Add($"fwd-{port} · {_localBindBox.Text.Trim()} → {_remoteHostBox.Text.Trim()}:{port}");
    }
}
