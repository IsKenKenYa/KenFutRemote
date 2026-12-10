// KenFutRemote Windows Native Shell (AGPL-3.0-only)
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class SidebarRenderer
{
    public static Button BuildSessionCard(DeviceItem device, Action onClick)
    {
        var button = NavButton($"会话中 · {device.DisplayName}", KfrIcons.PlatformBadge(device.Platform, 24), false, true, onClick);
        button.Background = UiFactory.SuccessBg;
        return button;
    }

    public static Button DeviceButton(DeviceItem device, bool active, bool? online, Action onClick) =>
        NavButton(device.DisplayName, KfrIcons.PlatformBadge(device.Platform, 24), active, online, onClick);

    public static Button NavButton(string label, string glyph, bool active, bool? online, Action onClick) =>
        NavButton(label, UiFactory.Icon(glyph, 14, active ? UiFactory.AccentText : UiFactory.MutedText), active, online, onClick);

    private static Button NavButton(string label, UIElement icon, bool active, bool? online, Action onClick)
    {
        var row = new Grid { ColumnSpacing = 8 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(24) });
        row.ColumnDefinitions.Add(new ColumnDefinition());
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.Children.Add(icon);
        var text = new TextBlock
        {
            Text = label, FontSize = 13, VerticalAlignment = VerticalAlignment.Center,
            Foreground = active ? UiFactory.AccentText : UiFactory.SubtleText,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        Grid.SetColumn(text, 1);
        row.Children.Add(text);
        if (online is bool status)
        {
            var dot = UiFactory.StatusDot(status);
            Grid.SetColumn(dot, 2);
            row.Children.Add(dot);
        }

        var btn = new Button
        {
            Content = row,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Background = active ? UiFactory.SelectedBg : UiFactory.Transparent,
            BorderThickness = new Thickness(0),
            CornerRadius = UiFactory.RowRadius,
            Padding = new Thickness(8, 4, 8, 4),
            MinHeight = 34,
        };
        AutomationProperties.SetName(btn, online is bool isOnline ? $"{label}，{(isOnline ? "在线" : "离线")}" : label);
        UiFactory.SetButtonHover(btn, active ? UiFactory.SelectedBg : UiFactory.HoverBg, UiFactory.SubtleText);
        btn.Click += (_, _) => onClick();
        return btn;
    }

}
