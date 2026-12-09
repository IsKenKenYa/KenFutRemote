// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 通用表面、状态与文本样式。

using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;

namespace KenFutRemote.WinUI.Views;

internal static class UiFactory
{
    public static SolidColorBrush Brush(byte r, byte g, byte b, byte a = 255) => new(Color.FromArgb(a, r, g, b));

    public static CornerRadius OuterRadius => new(16);
    public static CornerRadius InnerRadius => new(8);
    public static SolidColorBrush CardBg => ThemeBrush("KfrCardBrush");
    public static SolidColorBrush CardBorder => ThemeBrush("KfrHighlightBrush");
    public static SolidColorBrush HoverBg => ThemeBrush("KfrHoverBrush");
    public static SolidColorBrush PrimaryBlue => Brush(0x0A, 0x84, 0xFF);
    public static SolidColorBrush SuccessGreen => Brush(0x22, 0xC5, 0x5E);
    public static SolidColorBrush DangerRed => Brush(0xDC, 0x26, 0x26);
    public static SolidColorBrush MutedText => ThemeBrush("KfrMutedBrush");
    public static SolidColorBrush SubtleText => ThemeBrush("KfrTextBrush");
    public static SolidColorBrush WhiteText => Brush(0xFF, 0xFF, 0xFF);

    private static SolidColorBrush ThemeBrush(string key)
    {
        var resources = Application.Current.Resources.ThemeDictionaries;
        string theme = new Windows.UI.ViewManagement.AccessibilitySettings().HighContrast ? "HighContrast" :
            Application.Current.RequestedTheme == ApplicationTheme.Light ? "Light" : "Dark";
        return (SolidColorBrush)((ResourceDictionary)resources[theme])[key];
    }

    public static AcrylicBrush ObsidianGlass() => new()
    {
        TintColor = Color.FromArgb(255, 17, 18, 21),
        TintOpacity = 0.78,
        TintLuminosityOpacity = 0.16,
        FallbackColor = Color.FromArgb(255, 27, 28, 31),
    };

    public static LinearGradientBrush VideoGlass() => new()
    {
        // SwapChainPanel 的视频不进入 Acrylic 取样范围，串流浮层使用独立的黑曜石表面。
        StartPoint = new Windows.Foundation.Point(0, 0),
        EndPoint = new Windows.Foundation.Point(0, 1),
        GradientStops =
        {
            new GradientStop { Color = Color.FromArgb(236, 39, 40, 44), Offset = 0 },
            new GradientStop { Color = Color.FromArgb(248, 17, 18, 21), Offset = 1 },
        },
    };

    public static void Tabular(DependencyObject element) =>
        Typography.SetNumeralAlignment(element, FontNumeralAlignment.Tabular);

    public static void SetMetricLabel(Button button, string text)
    {
        var label = new TextBlock { Text = text };
        Tabular(label);
        button.Content = label;
    }

    public static FontIcon Icon(string glyph, double size = 14, Brush? foreground = null) => new()
    {
        Glyph = glyph, FontSize = size,
        FontFamily = (FontFamily)Application.Current.Resources["KfrIconFont"],
        Foreground = foreground ?? MutedText,
    };

    public static Ellipse StatusDot(bool active) => new()
    {
        Width = 7, Height = 7, Fill = active ? SuccessGreen : MutedText,
        VerticalAlignment = VerticalAlignment.Center,
    };

    public static StackPanel Status(string label, string glyph, bool active)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, VerticalAlignment = VerticalAlignment.Center };
        row.Children.Add(StatusDot(active));
        row.Children.Add(Icon(glyph, 12));
        row.Children.Add(Caption(label, wrap: false));
        return row;
    }

    public static Border Card(UIElement child, Thickness? padding = null, Brush? bg = null, SolidColorBrush? border = null) =>
        new()
        {
            CornerRadius = OuterRadius,
            Background = bg ?? CardBg,
            BorderBrush = border ?? CardBorder,
            BorderThickness = new Thickness(1),
            Padding = padding ?? new Thickness(20, 18, 20, 18),
            Child = child,
        };

    public static void Elevate(UIElement element)
    {
        element.Shadow = new ThemeShadow();
        element.Translation = new System.Numerics.Vector3(0, 0, 12);
    }

    public static void KeepVideoFocus(Button button, Action? restoreFocus)
    {
        if (restoreFocus is null) return;
        button.IsTabStop = false;
        button.AllowFocusOnInteraction = false;
        button.Click += (_, _) => restoreFocus();
    }

    public static TextBlock Title(string text, double size = 15) => new()
    {
        Text = text,
        FontSize = size,
        FontWeight = FontWeights.SemiBold,
        Foreground = SubtleText,
        TextWrapping = TextWrapping.Wrap,
    };

    public static TextBlock Caption(string text, SolidColorBrush? fg = null, bool wrap = true)
    {
        var caption = new TextBlock
        {
            Text = text, FontSize = 12, Foreground = fg ?? MutedText,
            TextWrapping = wrap ? TextWrapping.Wrap : TextWrapping.NoWrap,
        };
        Tabular(caption);
        return caption;
    }

    public static Button PrimaryButton(string label, RoutedEventHandler onClick, double minWidth = 0)
    {
        var btn = new Button
        {
            Content = label,
            Background = PrimaryBlue,
            Foreground = WhiteText,
            CornerRadius = InnerRadius,
            Padding = new Thickness(16, 8, 16, 8),
            BorderThickness = new Thickness(0),
            MinWidth = minWidth,
        };
        Tabular(btn);
        btn.Click += onClick;
        return btn;
    }

    public static Button SecondaryButton(string label, RoutedEventHandler? onClick = null, SolidColorBrush? bg = null)
    {
        var btn = new Button
        {
            Content = label,
            Background = bg ?? HoverBg,
            Foreground = bg is null ? SubtleText : WhiteText,
            CornerRadius = InnerRadius,
            Padding = new Thickness(12, 7, 12, 7),
            BorderBrush = CardBorder,
            BorderThickness = new Thickness(1),
        };
        Tabular(btn);
        if (onClick is not null) btn.Click += onClick;
        return btn;
    }

    public static Border Pill(string text, SolidColorBrush bg, SolidColorBrush fg) => new()
    {
        CornerRadius = new CornerRadius(10),
        Background = bg,
        Padding = new Thickness(8, 3, 8, 3),
        Child = new TextBlock { Text = text, FontSize = 11, FontWeight = FontWeights.SemiBold, Foreground = fg },
    };

    public static Grid KeyValueRow(string label, string value, SolidColorBrush? valueBrush = null)
    {
        var g = new Grid { Margin = new Thickness(0, 2, 0, 2) };
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(170) });
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        var l = new TextBlock { Text = label, FontSize = 12.5, Foreground = MutedText };
        var v = new TextBlock { Text = value, FontSize = 12.5, Foreground = valueBrush ?? SubtleText, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        Tabular(v);
        Grid.SetColumn(v, 1);
        g.Children.Add(l);
        g.Children.Add(v);
        return g;
    }

    public static async Task ShowMessageAsync(XamlRoot xamlRoot, string title, string content, string closeText = "好")
    {
        var dlg = new ContentDialog
        {
            XamlRoot = xamlRoot,
            Title = title,
            Content = new TextBlock { Text = content, TextWrapping = TextWrapping.Wrap, Foreground = SubtleText, IsTextSelectionEnabled = true },
            CloseButtonText = closeText,
        };
        await dlg.ShowAsync();
    }

    public static async Task<string?> PromptPasscodeAsync(XamlRoot xamlRoot, string title, string subtitle, string primaryText, string cancelText)
    {
        var box = new TextBox
        {
            PlaceholderText = "6 位验证码",
            MaxLength = 6,
            FontSize = 18,
            HorizontalAlignment = HorizontalAlignment.Stretch,
        };
        var panel = new StackPanel { Spacing = 10 };
        panel.Children.Add(Caption(subtitle));
        panel.Children.Add(box);

        var dlg = new ContentDialog
        {
            XamlRoot = xamlRoot,
            Title = title,
            Content = panel,
            PrimaryButtonText = primaryText,
            CloseButtonText = cancelText,
            DefaultButton = ContentDialogButton.Primary,
        };
        var res = await dlg.ShowAsync();
        if (res != ContentDialogResult.Primary) return null;
        string code = box.Text.Trim();
        return code.Length == 6 && code.All(char.IsAsciiDigit) ? code : "";
    }
}
