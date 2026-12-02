// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Sidebar navigation & health-banner renderer (keeps MainWindow.xaml.cs strictly <= 200 lines).

using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.SystemSetup;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class SidebarRenderer
{
    public static Button NavButton(string label, string glyph, bool active, bool showOnlineDot, Action onClick)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        if (showOnlineDot)
            row.Children.Add(new Border { Width = 6, Height = 6, CornerRadius = new CornerRadius(3), Background = UiFactory.SuccessGreen, VerticalAlignment = VerticalAlignment.Center });
        row.Children.Add(new FontIcon { Glyph = glyph, FontSize = 13, Foreground = active ? UiFactory.PrimaryBlue : UiFactory.MutedText });
        row.Children.Add(new TextBlock { Text = label, FontSize = 13, Foreground = active ? UiFactory.WhiteText : UiFactory.SubtleText, TextTrimming = TextTrimming.CharacterEllipsis });

        var btn = new Button
        {
            Content = row,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Background = active ? UiFactory.Brush(0x2F, 0x31, 0x36) : UiFactory.Brush(0, 0, 0, 0),
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(10, 7, 10, 7),
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

    public static UIElement? BuildHealthBanner(
        WindowsSystemSnapshot snap,
        bool hostRunning,
        string? hostError,
        Func<bool, Task<ElevatedActionResult>> onFix,
        Action<string, string> onErrorDialog)
    {
        if (!snap.NeedsAttention && hostRunning) return null;

        bool hasConflict = snap.HasLegacyConflict || !hostRunning;
        var row = new Grid { ColumnSpacing = 12 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var left = new StackPanel { Spacing = 3 };
        left.Children.Add(UiFactory.Title(
            hasConflict
                ? (AppStrings.IsEnglish ? "Legacy background process or port conflict detected" : "检测到旧版后台进程占用 :52888，点击一键清理即可恢复")
                : AppStrings.T("fw.banner_title"),
            13.5));
        left.Children.Add(UiFactory.Caption(
            hasConflict
                ? (hostError ?? "检测到旧版 kfrd.exe 占用了 UDP :52888，清理后本应用将在单端口 :52888 统一承载认证与媒体。")
                : AppStrings.T("fw.banner_desc"),
            UiFactory.Brush(0xFE, 0xCA, 0xCA)));
        row.Children.Add(left);

        var fixBtn = UiFactory.PrimaryButton(
            hasConflict ? (AppStrings.IsEnglish ? "Clean & Fix (UAC)" : "一键清理并修复") : AppStrings.T("fw.banner_btn"),
            null!);
        fixBtn.Background = hasConflict ? UiFactory.DangerRed : UiFactory.PrimaryBlue;
        fixBtn.Click += async (_, _) =>
        {
            fixBtn.IsEnabled = false;
            var res = await onFix(hasConflict);
            fixBtn.IsEnabled = true;
            if (!res.Ok)
            {
                onErrorDialog(res.Summary, string.IsNullOrWhiteSpace(res.Details) ? $"退出码：{res.ExitCode}" : res.Details);
            }
        };
        Grid.SetColumn(fixBtn, 1);
        row.Children.Add(fixBtn);

        return UiFactory.Card(row, new Thickness(16, 12, 16, 12),
            hasConflict ? UiFactory.Brush(0x3B, 0x16, 0x19) : UiFactory.Brush(0x16, 0x26, 0x3D),
            hasConflict ? UiFactory.Brush(0x99, 0x1B, 0x1B) : UiFactory.Brush(0x1D, 0x4E, 0xD8));
    }
}
