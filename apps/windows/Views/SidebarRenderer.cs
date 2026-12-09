// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Sidebar navigation & health-banner renderer (keeps MainWindow.xaml.cs strictly <= 200 lines).

using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.SystemSetup;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class SidebarRenderer
{
    public static Button BuildHostStatusCard(
        bool isHostingActive,
        string? activeSessionDeviceName,
        Action onClick)
    {
        bool highlight = isHostingActive || !string.IsNullOrWhiteSpace(activeSessionDeviceName);
        string title = !string.IsNullOrWhiteSpace(activeSessionDeviceName)
            ? (AppStrings.IsEnglish ? "Active Remote Session" : "远控会话进行中")
            : (isHostingActive
                ? (AppStrings.IsEnglish ? "Host Ready · :52888" : "本机服务已就绪")
                : (AppStrings.IsEnglish ? "Remote Assist Paused" : "本机远控已暂停"));
        string subtitle = !string.IsNullOrWhiteSpace(activeSessionDeviceName)
            ? activeSessionDeviceName
            : (isHostingActive
                ? (AppStrings.IsEnglish ? "Single-port :52888 listening" : "单端口 :52888 · 免码/协助待命")
                : (AppStrings.IsEnglish ? "Click to enable Remote Assist" : "点击前往开启远程协助"));

        var stack = new StackPanel { Spacing = 3 };
        stack.Children.Add(UiFactory.Status(title, "\uE7F4", highlight));
        var hint = UiFactory.Caption(subtitle, wrap: false);
        hint.TextTrimming = TextTrimming.CharacterEllipsis;
        stack.Children.Add(hint);

        var btn = new Button
        {
            Content = stack,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Background = UiFactory.CardBg,
            BorderBrush = UiFactory.CardBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = UiFactory.OuterRadius,
            Padding = new Thickness(12, 10, 12, 10),
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

    public static Button NavButton(string label, string glyph, bool active, bool? online, Action onClick)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        row.Children.Add(UiFactory.Icon(glyph, 13, active ? UiFactory.PrimaryBlue : UiFactory.MutedText));
        if (online is bool status) row.Children.Add(UiFactory.StatusDot(status));
        row.Children.Add(new TextBlock { Text = label, FontSize = 13, Foreground = UiFactory.SubtleText, TextTrimming = TextTrimming.CharacterEllipsis });

        var btn = new Button
        {
            Content = row,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Background = active ? UiFactory.HoverBg : UiFactory.Brush(0, 0, 0, 0),
            BorderThickness = new Thickness(0),
            CornerRadius = UiFactory.InnerRadius,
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

        string detailText;
        if (hasConflict)
        {
            bool isPortInUse = (hostError ?? "").Contains("port_in_use", StringComparison.OrdinalIgnoreCase);
            detailText = isPortInUse
                ? (AppStrings.IsEnglish
                    ? "A legacy background process (kfrd) is occupying UDP port 52888. Click Clean & Fix to restore."
                    : "本机旧版后台进程（kfrd）正在占用 52888 端口，点击右侧「一键清理并修复」即可恢复。")
                : (AppStrings.IsEnglish
                    ? "Detected legacy kfrd background process. Click Clean & Fix to switch to single-port mode."
                    : "检测到旧版后台进程残留，清理后本应用将在单端口 52888 统一提供直连与画面服务。");
        }
        else
        {
            detailText = AppStrings.T("fw.banner_desc");
        }

        var left = new StackPanel { Spacing = 3 };
        left.Children.Add(UiFactory.Title(
            hasConflict
                ? (AppStrings.IsEnglish ? "Legacy background process conflict" : "检测到旧版后台进程占用端口，点击一键清理即可恢复")
                : AppStrings.T("fw.banner_title"),
            13.5));
        left.Children.Add(UiFactory.Caption(detailText));
        row.Children.Add(left);

        var fixBtn = UiFactory.PrimaryButton(
            hasConflict ? (AppStrings.IsEnglish ? "Clean & Fix" : "一键清理并修复") : AppStrings.T("fw.banner_btn"),
            null!);
        fixBtn.VerticalAlignment = VerticalAlignment.Center;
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
            UiFactory.CardBg,
            hasConflict ? UiFactory.Brush(0x99, 0x1B, 0x1B) : UiFactory.Brush(0x1D, 0x4E, 0xD8));
    }
}
