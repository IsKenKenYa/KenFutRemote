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
    private static readonly Windows.UI.ViewManagement.AccessibilitySettings Accessibility = new();

    public static SolidColorBrush Brush(byte r, byte g, byte b, byte a = 255) => new(Color.FromArgb(a, r, g, b));

    public static CornerRadius PanelRadius => new(16);
    public static CornerRadius CardRadius => new(12);
    public static CornerRadius RowRadius => new(8);
    public static CornerRadius ControlRadius => new(6);
    public static FontFamily MonoFont { get; } = new("Cascadia Mono, Consolas");
    public static SolidColorBrush CardBg => ThemeBrush("KfrCardBrush");
    public static SolidColorBrush CardBorder => ThemeBrush("KfrBorderBrush");
    public static SolidColorBrush StrongBorder => ThemeBrush("KfrStrongBorderBrush");
    public static SolidColorBrush HoverBg => ThemeBrush("KfrHoverBrush");
    public static SolidColorBrush SubtleBg => ThemeBrush("KfrSubtleBrush");
    public static SolidColorBrush SelectedBg => ThemeBrush("KfrSelectedBrush");
    public static SolidColorBrush PrimaryBlue => ThemeBrush("KfrAccentBrush");
    public static SolidColorBrush AccentText => ThemeBrush("KfrAccentTextBrush");
    public static SolidColorBrush SuccessGreen => ThemeBrush("KfrSuccessBrush");
    public static SolidColorBrush SuccessText => ThemeBrush("KfrSuccessTextBrush");
    public static SolidColorBrush SuccessBg => ThemeBrush("KfrSuccessBgBrush");
    public static SolidColorBrush DangerRed => ThemeBrush("KfrDangerBrush");
    public static SolidColorBrush MutedText => ThemeBrush("KfrMutedBrush");
    public static SolidColorBrush SubtleText => ThemeBrush("KfrTextBrush");
    public static SolidColorBrush TertiaryText => ThemeBrush("KfrTertiaryBrush");
    public static SolidColorBrush BrandBadgeBg => Accessibility.HighContrast
        ? ResourceBrush("KfrOnAccentBrush") : ThemeBrush("KfrBrandBadgeBrush");
    public static SolidColorBrush Transparent { get; } = Brush(0, 0, 0, 0);

    private static ResourceDictionary CurrentPalette => (ResourceDictionary)Application.Current.Resources.ThemeDictionaries[
        Accessibility.HighContrast ? "HighContrast" :
        Application.Current.RequestedTheme == ApplicationTheme.Light ? "Light" : "Dark"];

    private static SolidColorBrush ThemeBrush(string key) => (SolidColorBrush)CurrentPalette[key];
    private static SolidColorBrush ResourceBrush(string key) => (SolidColorBrush)Application.Current.Resources[key];
    private static SolidColorBrush OnAccent => Accessibility.HighContrast
        ? ThemeBrush("KfrOnAccentBrush") : ResourceBrush("KfrOnAccentBrush");

    public static SolidColorBrush OverlayBg => ResourceBrush("KfrOverlayBgBrush");
    public static SolidColorBrush OverlayBorder => ResourceBrush("KfrOverlayBorderBrush");
    public static SolidColorBrush OverlayText => ResourceBrush("KfrOverlayTextBrush");
    public static SolidColorBrush OverlayMuted => ResourceBrush("KfrOverlayMutedBrush");
    public static SolidColorBrush OverlayButton => ResourceBrush("KfrOverlayButtonBrush");
    public static SolidColorBrush OverlayButtonHover => ResourceBrush("KfrOverlayButtonHoverBrush");
    public static SolidColorBrush OverlayLive => ResourceBrush("KfrOverlayLiveBrush");
    public static SolidColorBrush OverlayWarning => ResourceBrush("KfrOverlayWarningBrush");
    public static SolidColorBrush OverlayDanger => ResourceBrush("KfrOverlayDangerBrush");
    public static SolidColorBrush OverlayAccent => (SolidColorBrush)((ResourceDictionary)Application.Current.Resources.ThemeDictionaries["Dark"])["KfrAccentBrush"];

    public static Brush DeviceHero(bool online)
    {
        if (Accessibility.HighContrast) return CardBg;
        var palette = CurrentPalette;
        return new LinearGradientBrush
        {
            StartPoint = new Windows.Foundation.Point(0, 0),
            EndPoint = new Windows.Foundation.Point(1, 1),
            GradientStops =
            {
                new GradientStop { Color = (Color)palette[online ? "KfrHeroA" : "KfrHeroOfflineA"], Offset = 0 },
                new GradientStop { Color = (Color)palette[online ? "KfrHeroB" : "KfrHeroOfflineB"], Offset = 1 },
            },
        };
    }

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
        Width = 6, Height = 6, Fill = active ? SuccessGreen : TertiaryText,
        VerticalAlignment = VerticalAlignment.Center,
    };

    public static StackPanel Status(bool active)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, VerticalAlignment = VerticalAlignment.Center };
        row.Children.Add(StatusDot(active));
        row.Children.Add(Caption(active ? "在线" : "离线", active ? SuccessText : MutedText, wrap: false));
        return row;
    }

    public static Border Card(UIElement child, Thickness? padding = null, Brush? bg = null, SolidColorBrush? border = null) =>
        new()
        {
            CornerRadius = CardRadius,
            Background = bg ?? CardBg,
            BorderBrush = border ?? CardBorder,
            BorderThickness = new Thickness(1),
            Padding = padding ?? new Thickness(16),
            Child = child,
        };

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
            Foreground = OnAccent,
            CornerRadius = ControlRadius,
            Padding = new Thickness(12, 7, 12, 7),
            BorderThickness = new Thickness(0),
            MinWidth = minWidth,
        };
        SetButtonHover(btn, ThemeBrush("KfrAccentHoverBrush"), OnAccent);
        Tabular(btn);
        btn.Click += onClick;
        return btn;
    }

    public static Button SecondaryButton(string label, RoutedEventHandler? onClick = null, SolidColorBrush? bg = null)
    {
        var btn = new Button
        {
            Content = label,
            Background = bg ?? SubtleBg,
            Foreground = bg is null ? SubtleText : OnAccent,
            CornerRadius = ControlRadius,
            Padding = new Thickness(12, 7, 12, 7),
            BorderBrush = StrongBorder,
            BorderThickness = new Thickness(1),
        };
        Tabular(btn);
        if (onClick is not null) btn.Click += onClick;
        return btn;
    }

    public static void SetButtonHover(Button button, SolidColorBrush background, SolidColorBrush foreground)
    {
        button.Resources["ButtonBackgroundPointerOver"] = background;
        button.Resources["ButtonForegroundPointerOver"] = foreground;
    }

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

}
