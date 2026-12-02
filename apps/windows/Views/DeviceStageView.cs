// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin Device Stage & All-Devices Grid views. Zero business logic: delegates connect/disconnect to MainWindow.

using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Text;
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
        Action<DeviceItem> onRemoveHost)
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

        var heroGrid = new Grid { Height = 270 };
        heroGrid.Children.Add(new Border
        {
            CornerRadius = new CornerRadius(14, 14, 0, 0),
            Background = heroBrush,
        });

        var scrim = new LinearGradientBrush { StartPoint = new Point(0, 0.35), EndPoint = new Point(0, 1) };
        scrim.GradientStops.Add(new GradientStop { Color = Color.FromArgb(0, 0, 0, 0), Offset = 0 });
        scrim.GradientStops.Add(new GradientStop { Color = Color.FromArgb(195, 14, 16, 22), Offset = 1 });
        heroGrid.Children.Add(new Border { CornerRadius = new CornerRadius(14, 14, 0, 0), Background = scrim });

        var bottomOverlay = new Grid { VerticalAlignment = VerticalAlignment.Bottom, Padding = new Thickness(22, 0, 22, 18) };
        bottomOverlay.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        bottomOverlay.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var meta = new StackPanel { Spacing = 4, VerticalAlignment = VerticalAlignment.Bottom };
        var titleRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        titleRow.Children.Add(new TextBlock { Text = device.DisplayName, FontSize = 21, FontWeight = FontWeights.Bold, Foreground = UiFactory.WhiteText });
        if (isPairedUnattended)
        {
            titleRow.Children.Add(UiFactory.Pill(
                AppStrings.IsEnglish ? "Unattended Ready" : "已配对 · 免码直连",
                UiFactory.Brush(0x14, 0x53, 0x2D, 220),
                UiFactory.Brush(0x86, 0xEF, 0xAC)));
        }
        meta.Children.Add(titleRow);
        string subLine = isSelfHost
            ? $"{device.PlatformDisplayName} · {device.ResolutionHint}"
            : $"{device.PlatformDisplayName} · {device.ObservedAddress ?? device.Id}";
        meta.Children.Add(new TextBlock { Text = subLine, FontSize = 12.5, Foreground = UiFactory.Brush(0xE5, 0xE7, 0xEB) });
        bottomOverlay.Children.Add(meta);

        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Bottom };
        if (activeSession is not null)
        {
            actions.Children.Add(UiFactory.PrimaryButton(AppStrings.T("action.show_window"), (_, _) => onFocusWindow()));
            actions.Children.Add(UiFactory.SecondaryButton(AppStrings.T("action.disconnect"), (_, _) => onDisconnect(), UiFactory.DangerRed));
        }
        else
        {
            actions.Children.Add(UiFactory.PrimaryButton(
                "▶  " + AppStrings.T("action.enter_control"),
                (_, _) => onConnect(device, SharePermission.Control)));
        }
        Grid.SetColumn(actions, 1);
        bottomOverlay.Children.Add(actions);
        heroGrid.Children.Add(bottomOverlay);

        // Quick action bar under hero
        var bar = new Grid
        {
            Background = UiFactory.Brush(0x1A, 0x1A, 0x1D),
            BorderBrush = UiFactory.CardBorder,
            BorderThickness = new Thickness(1, 0, 1, 1),
            CornerRadius = new CornerRadius(0, 0, 14, 14),
            Padding = new Thickness(12, 8, 12, 8),
        };
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var viewBtn = UiFactory.SecondaryButton(AppStrings.T("action.watch_mode"), (_, _) => onConnect(device, SharePermission.ViewOnly));
        viewBtn.HorizontalAlignment = HorizontalAlignment.Stretch;
        viewBtn.Margin = new Thickness(0, 0, 8, 0);
        bar.Children.Add(viewBtn);

        var modeHint = new TextBlock
        {
            Text = isSelfHost
                ? (AppStrings.IsEnglish ? "Local hardware preview" : "本机零拷贝画面自测")
                : (isPairedUnattended
                    ? (AppStrings.IsEnglish ? "Click Connect for instant zero-code login" : "已配对设备，点击「进入远控」免码秒连")
                    : (AppStrings.IsEnglish ? "First connect pairs automatically" : "首次连接输入 6 位码后将自动记住")),
            FontSize = 12,
            Foreground = UiFactory.MutedText,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(8, 0, 8, 0),
        };
        Grid.SetColumn(modeHint, 1);
        bar.Children.Add(modeHint);

        if (!isSelfHost && !device.IsShared)
        {
            var rmBtn = UiFactory.SecondaryButton(AppStrings.IsEnglish ? "Remove" : "移除设备", (_, _) => onRemoveHost(device));
            Grid.SetColumn(rmBtn, 2);
            bar.Children.Add(rmBtn);
        }

        var heroCard = new StackPanel { Spacing = 0 };
        heroCard.Children.Add(heroGrid);
        heroCard.Children.Add(bar);
        root.Children.Add(heroCard);

        // Clean compact connection info card
        var infoBody = new StackPanel { Spacing = 6 };
        infoBody.Children.Add(UiFactory.Title(AppStrings.T("stage.connection_info"), 13.5));
        infoBody.Children.Add(UiFactory.Caption(
            $"{(isPairedUnattended ? (AppStrings.IsEnglish ? "Paired Unattended" : "免码无人值守直连") : AppStrings.T("stage.lan_direct"))} · {streamSettings.CodecDisplayName} {streamSettings.TargetFps} FPS · {streamSettings.BitrateMbps} Mbps"));
        root.Children.Add(UiFactory.Card(infoBody, new Thickness(18, 14, 18, 14)));

        return root;
    }

    public static UIElement BuildAllDevices(
        IReadOnlyList<DeviceItem> devices,
        HashSet<string> pairedEndpoints,
        Action<DeviceItem> onSelect,
        Action<DeviceItem, SharePermission> onConnect)
    {
        var root = new StackPanel { Spacing = 14 };
        root.Children.Add(UiFactory.Title(AppStrings.T("nav.all_devices"), 18));

        foreach (var d in devices)
        {
            bool paired = d.ObservedAddress is not null && pairedEndpoints.Contains(d.ObservedAddress);
            var row = new Grid();
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var left = new StackPanel { Spacing = 4 };
            var head = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
            head.Children.Add(UiFactory.Title(d.DisplayName, 14.5));
            if (paired)
            {
                head.Children.Add(UiFactory.Pill(
                    AppStrings.IsEnglish ? "Paired" : "免码已配对",
                    UiFactory.Brush(0x14, 0x53, 0x2D, 200),
                    UiFactory.Brush(0x86, 0xEF, 0xAC)));
            }
            left.Children.Add(head);
            left.Children.Add(UiFactory.Caption($"{d.PlatformDisplayName} · {d.ObservedAddress ?? d.ResolutionHint}"));
            row.Children.Add(left);

            var btns = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center };
            btns.Children.Add(UiFactory.SecondaryButton(AppStrings.T("action.details"), (_, _) => onSelect(d)));
            btns.Children.Add(UiFactory.PrimaryButton(AppStrings.T("action.enter_control"), (_, _) => onConnect(d, SharePermission.Control)));
            Grid.SetColumn(btns, 1);
            row.Children.Add(btns);

            root.Children.Add(UiFactory.Card(row, new Thickness(16, 14, 16, 14)));
        }

        return root;
    }
}
