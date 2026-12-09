// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin Device Stage & All-Devices Grid views. Zero business logic: delegates connect/disconnect to MainWindow.

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.UI;

namespace KenFutRemote.WinUI.Views;

internal static class DeviceStageView
{
    public static UIElement BuildDetail(
        DeviceItem device,
        ActiveStreamSession? activeSession,
        StreamSettings streamSettings,
        bool isPairedUnattended,
        bool isSelfHost,
        UIElement? topBanner,
        Action<DeviceItem, SharePermission> onConnect,
        Action onFocusWindow,
        Action onDisconnect,
        Action<DeviceItem> onRemoveHost,
        Action<DeviceItem>? onToggleFavorite = null,
        Action<DeviceItem>? onEditAddressBook = null,
        Action<DeviceItem>? onFileTransfer = null,
        Action<DeviceItem>? onTerminal = null,
        Action<DeviceItem>? onPortForward = null,
        Action? onStreamSettings = null,
        bool isRustDesk = false)
    {
        var root = new StackPanel { Spacing = 16 };
        if (topBanner is not null) root.Children.Add(topBanner);

        // Hero Gradient Card (matches macOS DeviceStageView aesthetic)
        var heroBrush = new LinearGradientBrush { StartPoint = new Point(0, 0), EndPoint = new Point(1, 1) };
        if (device.Platform == DevicePlatform.Macos)
        {
            heroBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 0x9C, 0xC6, 0xFA), Offset = 0 });
            heroBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 0x4E, 0x9F, 0xF5), Offset = 0.5 });
            heroBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 0x7A, 0xB8, 0xF5), Offset = 1 });
        }
        else
        {
            heroBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 0x1D, 0x4E, 0xD8), Offset = 0 });
            heroBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 0x0F, 0x76, 0x6E), Offset = 0.6 });
            heroBrush.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 0x1E, 0x29, 0x3B), Offset = 1 });
        }

        var heroGrid = new Grid { Height = 240 };
        var heroRadius = new CornerRadius(16, 16, 0, 0);
        heroGrid.Children.Add(new Border
        {
            CornerRadius = heroRadius,
            Background = heroBrush,
        });
        var platformIcon = UiFactory.Icon("\uE7F4", 52, UiFactory.Brush(255, 255, 255, 115));
        platformIcon.HorizontalAlignment = HorizontalAlignment.Center;
        platformIcon.VerticalAlignment = VerticalAlignment.Center;
        heroGrid.Children.Add(platformIcon);

        var scrim = new LinearGradientBrush { StartPoint = new Point(0, 0.35), EndPoint = new Point(0, 1) };
        scrim.GradientStops.Add(new GradientStop { Color = Color.FromArgb(0, 0, 0, 0), Offset = 0 });
        scrim.GradientStops.Add(new GradientStop { Color = Color.FromArgb(195, 14, 16, 22), Offset = 1 });
        heroGrid.Children.Add(new Border { CornerRadius = heroRadius, Background = scrim });

        var meta = new StackPanel { Spacing = 4, Margin = new Thickness(16), VerticalAlignment = VerticalAlignment.Top };
        if (isPairedUnattended)
        {
            meta.Children.Add(UiFactory.Pill(
                AppStrings.IsEnglish ? "Unattended Ready" : "已配对 · 免码直连",
                UiFactory.Brush(0x14, 0x53, 0x2D, 220),
                UiFactory.Brush(0x86, 0xEF, 0xAC)));
        }
        string subLine = isSelfHost
            ? $"{device.PlatformDisplayName} · {device.ResolutionHint}"
            : $"{device.PlatformDisplayName} · {device.ObservedAddress ?? device.Id}";
        meta.Children.Add(new TextBlock { Text = subLine, FontSize = 12.5, Foreground = UiFactory.Brush(0xE5, 0xE7, 0xEB) });
        heroGrid.Children.Add(meta);

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 8,
            VerticalAlignment = VerticalAlignment.Bottom, HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 0, 0, 22),
        };
        if (activeSession is not null)
        {
            actions.Children.Add(UiFactory.PrimaryButton(AppStrings.T("action.show_window"), (_, _) => onFocusWindow()));
            actions.Children.Add(UiFactory.SecondaryButton(AppStrings.T("action.disconnect"), (_, _) => onDisconnect(), UiFactory.DangerRed));
        }
        else
        {
            var enter = UiFactory.PrimaryButton(
                isSelfHost ? "本机画面自测" : AppStrings.IsEnglish ? "Enter desktop →" : "进入桌面 →",
                (_, _) => onConnect(device, SharePermission.Control));
            enter.Background = UiFactory.ObsidianGlass();
            enter.CornerRadius = new CornerRadius(16);
            enter.Opacity = 0.86;
            heroGrid.PointerEntered += (_, _) => enter.Opacity = 1;
            heroGrid.PointerExited += (_, _) => enter.Opacity = 0.86;
            actions.Children.Add(enter);
        }
        heroGrid.Children.Add(actions);

        var bar = new Grid { Height = 43 };
        Button Tool(string glyph, string label, Action? action = null)
        {
            bool iconOnly = label.Length == 0;
            int column = bar.ColumnDefinitions.Count;
            bar.ColumnDefinitions.Add(new ColumnDefinition
            {
                Width = iconOnly ? new GridLength(52) : new GridLength(1, GridUnitType.Star),
            });
            var content = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
            content.Children.Add(UiFactory.Icon(glyph));
            if (!iconOnly) content.Children.Add(UiFactory.Caption(label, wrap: false));
            var button = new Button
            {
                Content = content, Background = UiFactory.Brush(0, 0, 0, 0),
                BorderBrush = UiFactory.CardBorder, BorderThickness = new Thickness(0, 0, iconOnly ? 0 : 1, 0),
                HorizontalAlignment = HorizontalAlignment.Stretch, VerticalAlignment = VerticalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Center, Padding = new Thickness(4, 0, 4, 0),
                CornerRadius = UiFactory.InnerRadius,
            };
            if (action is not null) button.Click += (_, _) => action();
            Grid.SetColumn(button, column);
            bar.Children.Add(button);
            return button;
        }

        if (!isRustDesk)
            Tool("\uE8B7", AppStrings.IsEnglish ? "Files" : "文件传输", () => onFileTransfer?.Invoke(device)).IsEnabled = onFileTransfer is not null;
        Tool("\uE7B3", AppStrings.IsEnglish ? "Watch" : "观看模式", () => onConnect(device, SharePermission.ViewOnly));
        if (!isRustDesk)
        {
            Tool("\uE756", AppStrings.IsEnglish ? "Terminal" : "终端", () => onTerminal?.Invoke(device)).IsEnabled = onTerminal is not null && !isSelfHost;
            Tool("\uE8AB", AppStrings.IsEnglish ? "Ports" : "端口映射", () => onPortForward?.Invoke(device)).IsEnabled = onPortForward is not null && !isSelfHost;
        }

        var menu = new MenuFlyout();
        void AddMenu(string label, Action action)
        {
            var item = new MenuFlyoutItem { Text = label };
            item.Click += (_, _) => action();
            menu.Items.Add(item);
        }
        if (onStreamSettings is not null)
            AddMenu(AppStrings.IsEnglish ? "Stream settings" : "串流设置", onStreamSettings);
        var summary = new MenuFlyoutItem { Text = $"{streamSettings.CodecDisplayName} · {streamSettings.TargetFps} FPS · {streamSettings.BitrateMbps} Mbps", IsEnabled = false };
        UiFactory.Tabular(summary);
        menu.Items.Add(summary);

        if (!isSelfHost && !device.IsShared)
        {
            if (onToggleFavorite is not null)
            {
                bool isFav = device.DisplayName.StartsWith("★ ", StringComparison.Ordinal);
                AddMenu(isFav ? "取消收藏" : "收藏", () => onToggleFavorite(device));
            }
            if (onEditAddressBook is not null)
                AddMenu(AppStrings.IsEnglish ? "Edit alias" : "修改设备别名", () => onEditAddressBook(device));
            AddMenu(AppStrings.IsEnglish ? "Remove" : "移除设备", () => onRemoveHost(device));
        }

        var more = Tool("\uF0E2", "");
        more.Flyout = menu;
        ToolTipService.SetToolTip(more, AppStrings.IsEnglish ? "Stream settings and device actions" : "串流设置与设备操作");
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(more, "串流设置与设备操作");

        var heroCard = new StackPanel { Spacing = 0 };
        heroCard.Children.Add(heroGrid);
        heroCard.Children.Add(new Border { Height = 1, Background = UiFactory.CardBorder });
        heroCard.Children.Add(bar);
        var frame = new Grid { MaxWidth = 600, Margin = new Thickness(0, 10, 0, 20) };
        frame.SizeChanged += (_, e) => heroGrid.Height = e.NewSize.Width / 2.5;
        var surface = new Border { Background = UiFactory.CardBg, CornerRadius = UiFactory.OuterRadius, Child = heroCard };
        UiFactory.Elevate(surface);
        frame.Children.Add(surface);
        frame.Children.Add(new Border
        {
            CornerRadius = UiFactory.OuterRadius, BorderBrush = UiFactory.CardBorder,
            BorderThickness = new Thickness(1), IsHitTestVisible = false,
        });
        root.Children.Add(frame);

        return root;
    }

    public static UIElement BuildAllDevices(
        IReadOnlyList<DeviceItem> devices,
        HashSet<string> pairedEndpoints,
        Action<DeviceItem> onSelect,
        Action<DeviceItem, SharePermission> onConnect,
        Action<DeviceItem>? onFileTransfer = null,
        Action<DeviceItem>? onTerminal = null,
        IReadOnlySet<string>? rustDeskPeers = null)
    {
        var root = new StackPanel { Spacing = 14 };

        foreach (var d in devices)
        {
            bool paired = d.ObservedAddress is not null && pairedEndpoints.Contains(d.ObservedAddress);
            var row = new Grid();
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var left = new StackPanel { Spacing = 3, VerticalAlignment = VerticalAlignment.Center };
            var head = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            head.Children.Add(UiFactory.Icon("\uE7F4"));
            head.Children.Add(UiFactory.StatusDot(d.IsOnline));
            head.Children.Add(UiFactory.Title(d.DisplayName, 14.5));
            head.Children.Add(UiFactory.Pill(
                d.PlatformDisplayName,
                UiFactory.Brush(0x27, 0x27, 0x2A, 220),
                UiFactory.MutedText));
            if (paired)
            {
                head.Children.Add(UiFactory.Pill(
                    AppStrings.IsEnglish ? "Paired" : "免码已配对",
                    UiFactory.Brush(0x1E, 0x3A, 0x8A, 200),
                    UiFactory.Brush(0x93, 0xC5, 0xFD)));
            }
            left.Children.Add(head);
            left.Children.Add(UiFactory.Caption($"{d.ObservedAddress ?? d.ResolutionHint}"));
            row.Children.Add(left);

            var btns = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center };
            btns.Children.Add(UiFactory.PrimaryButton(
                paired ? (AppStrings.IsEnglish ? "Quick Connect" : "免码秒连") : AppStrings.T("action.enter_control"),
                (_, _) => onConnect(d, SharePermission.Control)));
            if (onFileTransfer is not null && rustDeskPeers?.Contains(d.Id) != true)
            {
                btns.Children.Add(UiFactory.SecondaryButton(AppStrings.IsEnglish ? "Files" : "文件传输", (_, _) => onFileTransfer(d)));
            }
            if (onTerminal is not null && rustDeskPeers?.Contains(d.Id) != true)
            {
                btns.Children.Add(UiFactory.SecondaryButton(AppStrings.IsEnglish ? "Terminal" : "远程终端", (_, _) => onTerminal(d)));
            }
            btns.Children.Add(UiFactory.SecondaryButton(AppStrings.T("action.details"), (_, _) => onSelect(d)));
            Grid.SetColumn(btns, 1);
            row.Children.Add(btns);

            var card = UiFactory.Card(row, new Thickness(12, 0, 12, 0));
            card.Height = 56;
            card.CornerRadius = UiFactory.InnerRadius;
            root.Children.Add(card);
        }

        return root;
    }
}
