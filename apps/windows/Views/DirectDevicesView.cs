// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 添加直连或常用设备视图（与 macOS DirectDevicesView 对齐）。

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class DirectDevicesView
{
    private static readonly DevicePlatform[] PlatformValues =
    [
        DevicePlatform.Windows,
        DevicePlatform.Macos,
        DevicePlatform.Linux,
        DevicePlatform.Ios,
        DevicePlatform.Android,
        DevicePlatform.HarmonyOs,
    ];

    internal static UIElement Build(
        IEnumerable<DeviceItem> devices,
        Action<string, string, string, DevicePlatform, bool> onConnectAndAdd,
        Action<DeviceItem> onConnect,
        Action<DeviceItem> onRemove,
        Func<Task> onRefresh,
        out Action<IEnumerable<DeviceItem>> update,
        Func<string, string?>? getWakeOnLanMac = null,
        Action<DeviceItem>? onEditDevice = null,
        Action<DeviceItem>? onWakeOnLan = null)
    {
        // ===== 上半卡：添加直连或常用设备 =====
        var addHeader = new Border
        {
            Padding = new Thickness(18, 12, 18, 12),
            Child = UiFactory.Title("添加直连或常用设备", 15),
        };

        var addressBox = new TextBox
        {
            Header = "设备地址或编号",
            PlaceholderText = "192.168.1.20 或 9 位设备编号",
        };
        var aliasBox = new TextBox
        {
            Header = "设备别名（仅限设备编号）",
            PlaceholderText = "例如：工作室主机",
            Width = 200,
        };
        var passwordBox = new PasswordBox
        {
            Header = "访问密码（可选）",
            PlaceholderText = "一次性或固定密码",
            Width = 200,
        };
        var platformCombo = new ComboBox
        {
            Header = "目标系统",
            ItemsSource = PlatformValues.Select(p => p.DisplayName()).ToArray(),
            SelectedIndex = 0,
            Width = 148,
        };
        var viewOnlyCheck = new CheckBox
        {
            Content = "仅观看",
            VerticalAlignment = VerticalAlignment.Bottom,
            Margin = new Thickness(0, 0, 0, 2),
        };
        var aliasHint = UiFactory.Caption("直接连接 IP:端口 不支持保存别名；如需保存别名，请填写 9 位设备编号。");
        aliasHint.Visibility = Visibility.Collapsed;
        var errorText = UiFactory.Caption("", UiFactory.DangerRed);
        errorText.Visibility = Visibility.Collapsed;

        var connectButton = UiFactory.PrimaryButton("连接并添加");
        connectButton.VerticalAlignment = VerticalAlignment.Bottom;
        connectButton.IsEnabled = false;

        void SyncAddressState()
        {
            string raw = addressBox.Text.Trim();
            bool hasPort = raw.Contains(':');
            aliasBox.IsEnabled = !hasPort;
            aliasHint.Visibility = hasPort && !string.IsNullOrWhiteSpace(aliasBox.Text)
                ? Visibility.Visible
                : Visibility.Collapsed;
            connectButton.IsEnabled = raw.Length > 0;
            if (raw.Length > 0) errorText.Visibility = Visibility.Collapsed;
        }

        void Submit()
        {
            string target = addressBox.Text.Trim().Replace(" ", "");
            if (target.Length == 0)
            {
                errorText.Text = "请输入设备编号或直连 IP 地址。";
                errorText.Visibility = Visibility.Visible;
                return;
            }
            string alias = target.Contains(':') ? "" : aliasBox.Text.Trim();
            var platform = platformCombo.SelectedIndex >= 0 && platformCombo.SelectedIndex < PlatformValues.Length
                ? PlatformValues[platformCombo.SelectedIndex]
                : DevicePlatform.Windows;
            onConnectAndAdd(target, passwordBox.Password, alias, platform, viewOnlyCheck.IsChecked == true);
            passwordBox.Password = "";
            if (!string.IsNullOrEmpty(alias)) aliasBox.Text = "";
        }

        addressBox.TextChanged += (_, _) => SyncAddressState();
        aliasBox.TextChanged += (_, _) => SyncAddressState();
        connectButton.Click += (_, _) => Submit();
        Task SubmitAsync() { Submit(); return Task.CompletedTask; }
        UiFactory.SubmitOnEnter(addressBox, SubmitAsync);
        UiFactory.SubmitOnEnter(aliasBox, SubmitAsync);
        UiFactory.SubmitOnEnter(passwordBox, SubmitAsync);

        var row1 = new Grid { ColumnSpacing = 12 };
        row1.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row1.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row1.Children.Add(addressBox);
        Grid.SetColumn(aliasBox, 1);
        row1.Children.Add(aliasBox);

        var row2 = new Grid { ColumnSpacing = 12 };
        row2.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row2.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row2.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row2.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row2.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row2.Children.Add(passwordBox);
        Grid.SetColumn(platformCombo, 1);
        row2.Children.Add(platformCombo);
        Grid.SetColumn(viewOnlyCheck, 2);
        row2.Children.Add(viewOnlyCheck);
        Grid.SetColumn(connectButton, 4);
        row2.Children.Add(connectButton);

        var addBody = new StackPanel
        {
            Spacing = 12,
            Padding = new Thickness(18, 14, 18, 18),
            Children =
            {
                UiFactory.Caption("支持输入局域网直连地址（如 192.168.1.20:21118 或虚拟网 IP）或 9 位设备编号。"),
                row1,
                aliasHint,
                errorText,
                row2,
            },
        };
        var addCard = UiFactory.Card(new StackPanel
        {
            Children = { addHeader, new Border { Height = 1, Background = UiFactory.CardBorder }, addBody },
        }, new Thickness(0));

        // ===== 下半卡：已登记设备列表 =====
        var listTitle = UiFactory.Title("已登记设备", 15);
        listTitle.VerticalAlignment = VerticalAlignment.Center;
        var refreshBtn = UiFactory.SecondaryButton("刷新");
        refreshBtn.Click += async (_, _) =>
        {
            refreshBtn.IsEnabled = false;
            try { await onRefresh(); }
            finally { refreshBtn.IsEnabled = true; }
        };
        var listHeader = new Grid { Padding = new Thickness(18, 12, 18, 12) };
        listHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        listHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        listHeader.Children.Add(listTitle);
        Grid.SetColumn(refreshBtn, 1);
        listHeader.Children.Add(refreshBtn);

        var rowsPanel = new StackPanel { Spacing = 8 };
        var emptyHint = UiFactory.Caption("暂无已登记的远端设备。在上方输入对方设备编号或直连 IP 完成连接后，将自动保存于此。");

        void RenderList(IEnumerable<DeviceItem> items)
        {
            var list = items.ToArray();
            listTitle.Text = $"已登记设备（{list.Length} 台）";
            rowsPanel.Children.Clear();
            emptyHint.Visibility = list.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
            rowsPanel.Visibility = list.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
            foreach (var device in list)
            {
                var row = new Grid { ColumnSpacing = 12 };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                var badge = KfrIcons.PlatformBadge(device.Platform, 30);
                badge.VerticalAlignment = VerticalAlignment.Center;
                row.Children.Add(badge);

                string idText = device.FormattedId ?? KfrRdBridgeClient.FormatDeviceId(device.Id);
                string? savedMac = getWakeOnLanMac?.Invoke(device.Id);
                string metaText = string.IsNullOrWhiteSpace(savedMac)
                    ? $"{device.PlatformDisplayName} · {idText}"
                    : $"{device.PlatformDisplayName} · {idText} · MAC {savedMac}";
                var info = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
                info.Children.Add(new TextBlock
                {
                    Text = device.DisplayName,
                    FontSize = 13.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiFactory.SubtleText,
                    TextTrimming = TextTrimming.CharacterEllipsis,
                });
                var meta = UiFactory.Caption(metaText, wrap: false);
                meta.FontFamily = UiFactory.MonoFont;
                info.Children.Add(meta);
                Grid.SetColumn(info, 1);
                row.Children.Add(info);

                var status = UiFactory.Status(device.IsOnline);
                Grid.SetColumn(status, 2);
                row.Children.Add(status);

                var actionsStack = new StackPanel
                {
                    Orientation = Orientation.Horizontal,
                    Spacing = 6,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                if (!device.IsOnline && onWakeOnLan is not null)
                {
                    var wolBtn = UiFactory.SecondaryButton("远程唤醒 (WOL)", (_, _) => onWakeOnLan(device));
                    actionsStack.Children.Add(wolBtn);
                }
                if (onEditDevice is not null)
                {
                    var editBtn = UiFactory.SecondaryButton("编辑", (_, _) => onEditDevice(device));
                    ToolTipService.SetToolTip(editBtn, "编辑设备别名与远程唤醒 MAC 地址");
                    actionsStack.Children.Add(editBtn);
                }
                actionsStack.Children.Add(UiFactory.SecondaryButton("连接", (_, _) => onConnect(device)));

                var removeItemBtn = UiFactory.SecondaryButton("移除", (_, _) => onRemove(device));
                removeItemBtn.Foreground = UiFactory.DangerRed;
                actionsStack.Children.Add(removeItemBtn);

                Grid.SetColumn(actionsStack, 3);
                row.Children.Add(actionsStack);

                rowsPanel.Children.Add(new Border
                {
                    CornerRadius = UiFactory.RowRadius,
                    Background = UiFactory.SubtleBg,
                    Padding = new Thickness(12, 10, 12, 10),
                    Child = row,
                });
            }
        }

        update = RenderList;
        RenderList(devices);

        var listBody = new StackPanel
        {
            Spacing = 10,
            Padding = new Thickness(18, 14, 18, 18),
            Children = { emptyHint, rowsPanel },
        };
        var listCard = UiFactory.Card(new StackPanel
        {
            Children = { listHeader, new Border { Height = 1, Background = UiFactory.CardBorder }, listBody },
        }, new Thickness(0));

        return new StackPanel
        {
            Spacing = 14,
            MaxWidth = 840,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Children = { addCard, listCard },
        };
    }
}
