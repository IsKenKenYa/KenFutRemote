// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Sidebar navigation & health-banner renderer (keeps MainWindow.xaml.cs strictly <= 200 lines).

using KenFutRemote.WinUI.Localization;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.SystemSetup;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.UI;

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
            ? (AppStrings.IsEnglish ? $"Controlling {activeSessionDeviceName}" : $"正在控制 {activeSessionDeviceName}")
            : (isHostingActive
                ? (AppStrings.IsEnglish ? "Single-port :52888 listening" : "单端口 :52888 · 免码/协助待命")
                : (AppStrings.IsEnglish ? "Click to enable Remote Assist" : "点击前往开启远程协助"));

        Brush bg;
        if (highlight)
        {
            var grad = new LinearGradientBrush { StartPoint = new Point(0, 0), EndPoint = new Point(1, 1) };
            grad.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 0x24, 0x80, 0xFC), Offset = 0 });
            grad.GradientStops.Add(new GradientStop { Color = Color.FromArgb(255, 0x3D, 0x9E, 0xFF), Offset = 1 });
            bg = grad;
        }
        else
        {
            bg = UiFactory.Brush(0x2B, 0x2B, 0x30);
        }

        var titleRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
        titleRow.Children.Add(new Border
        {
            Width = 6,
            Height = 6,
            CornerRadius = new CornerRadius(3),
            Background = highlight ? UiFactory.WhiteText : UiFactory.MutedText,
            VerticalAlignment = VerticalAlignment.Center,
        });
        titleRow.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 13,
            FontWeight = FontWeights.Bold,
            Foreground = highlight ? UiFactory.WhiteText : UiFactory.SubtleText,
        });

        var stack = new StackPanel { Spacing = 3 };
        stack.Children.Add(titleRow);
        stack.Children.Add(new TextBlock
        {
            Text = subtitle,
            FontSize = 11,
            Foreground = highlight ? UiFactory.Brush(0xE8, 0xF1, 0xFF) : UiFactory.MutedText,
            TextTrimming = TextTrimming.CharacterEllipsis,
        });

        var btn = new Button
        {
            Content = stack,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Background = bg,
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(10),
            Padding = new Thickness(12, 10, 12, 10),
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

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
        left.Children.Add(UiFactory.Caption(detailText, UiFactory.Brush(0xFE, 0xCA, 0xCA)));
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
            hasConflict ? UiFactory.Brush(0x3B, 0x16, 0x19) : UiFactory.Brush(0x16, 0x26, 0x3D),
            hasConflict ? UiFactory.Brush(0x99, 0x1B, 0x1B) : UiFactory.Brush(0x1D, 0x4E, 0xD8));
    }
}
