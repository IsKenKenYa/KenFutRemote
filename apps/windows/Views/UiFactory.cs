// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 通用表面、状态与文本样式。

using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;

namespace KenFutRemote.WinUI.Views;

internal static class UiFactory
{
    private static readonly Windows.UI.ViewManagement.AccessibilitySettings Accessibility = new();

    internal static void SubmitOnEnter(Control field, Func<Task> submit) =>
        field.AddHandler(UIElement.KeyDownEvent, new KeyEventHandler(async (_, args) =>
        {
            if (args.Key != Windows.System.VirtualKey.Enter || args.KeyStatus.WasKeyDown) return;
            args.Handled = true;
            await submit();
        }), handledEventsToo: true);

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

    public static ElementTheme ActiveTheme { get; set; } = ElementTheme.Default;

    private static ResourceDictionary CurrentPalette
    {
        get
        {
            if (Accessibility.HighContrast)
                return (ResourceDictionary)Application.Current.Resources.ThemeDictionaries["HighContrast"];
            string key = ActiveTheme switch
            {
                ElementTheme.Light => "Light",
                ElementTheme.Dark => "Dark",
                _ => Application.Current.RequestedTheme == ApplicationTheme.Light ? "Light" : "Dark",
            };
            return (ResourceDictionary)Application.Current.Resources.ThemeDictionaries[key];
        }
    }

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

    public static Button PrimaryButton(string label, RoutedEventHandler? onClick = null, double minWidth = 0)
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
        if (onClick is not null) btn.Click += onClick;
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

    public static string FormatDeviceId(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw)) return "—";
        string compact = raw.Trim().Replace(" ", "");
        if (compact.Length >= 6 && compact.All(char.IsAsciiDigit))
        {
            var sb = new System.Text.StringBuilder(compact.Length + compact.Length / 3);
            for (int i = 0; i < compact.Length; i++)
            {
                if (i > 0 && i % 3 == 0) sb.Append(' ');
                sb.Append(compact[i]);
            }
            return sb.ToString();
        }
        return raw.Trim();
    }

    public static void CopyToClipboard(string text)
    {
        var package = new Windows.ApplicationModel.DataTransfer.DataPackage();
        package.SetText(text);
        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(package);
    }

    public static TextBlock SettingsGroupTitle(string text, bool isFirst = false) => new()
    {
        Text = text,
        FontSize = 14,
        FontWeight = FontWeights.SemiBold,
        Foreground = SubtleText,
        Margin = new Thickness(0, isFirst ? 0 : 16, 0, 6),
    };

    public static Border SettingsCard(string glyph, string title, string? description, FrameworkElement rightControl)
    {
        var grid = new Grid { ColumnSpacing = 14 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var icon = Icon(glyph, 18, SubtleText);
        icon.VerticalAlignment = VerticalAlignment.Center;
        grid.Children.Add(icon);

        var textStack = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Spacing = 2 };
        textStack.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 14,
            Foreground = SubtleText,
            TextWrapping = TextWrapping.Wrap,
        });
        if (!string.IsNullOrWhiteSpace(description))
            textStack.Children.Add(Caption(description));
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        rightControl.VerticalAlignment = VerticalAlignment.Center;
        Grid.SetColumn(rightControl, 2);
        grid.Children.Add(rightControl);

        return new Border
        {
            CornerRadius = ControlRadius,
            Background = CardBg,
            BorderBrush = CardBorder,
            BorderThickness = new Thickness(1),
            Padding = new Thickness(16, 12, 16, 12),
            MinHeight = 62,
            Child = grid,
        };
    }

    public static ToggleSwitch SettingsToggle(bool isOn, RoutedEventHandler? onToggled = null)
    {
        var toggle = new ToggleSwitch
        {
            IsOn = isOn,
            OnContent = "开",
            OffContent = "关",
            MinWidth = 0,
            Margin = new Thickness(0),
        };
        if (onToggled is not null) toggle.Toggled += onToggled;
        return toggle;
    }

    public static Border SegmentedControl(IReadOnlyList<string> options, int selectedIndex, Action<int> onSelect)
    {
        var panel = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 2 };
        var buttons = new List<Button>(options.Count);
        int current = Math.Clamp(selectedIndex, 0, Math.Max(0, options.Count - 1));

        void RefreshStyles()
        {
            for (int i = 0; i < buttons.Count; i++)
            {
                bool active = i == current;
                buttons[i].Background = active ? CardBg : Transparent;
                buttons[i].Foreground = active ? SubtleText : MutedText;
                buttons[i].FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal;
                SetButtonHover(buttons[i], active ? CardBg : HoverBg, SubtleText);
            }
        }

        for (int i = 0; i < options.Count; i++)
        {
            int index = i;
            var btn = new Button
            {
                Content = options[i],
                FontSize = 13,
                BorderThickness = new Thickness(0),
                CornerRadius = new CornerRadius(4),
                Padding = new Thickness(12, 4, 12, 4),
                MinHeight = 28,
            };
            Tabular(btn);
            btn.Click += (_, _) =>
            {
                if (current == index) return;
                current = index;
                RefreshStyles();
                onSelect(index);
            };
            buttons.Add(btn);
            panel.Children.Add(btn);
        }

        RefreshStyles();
        return new Border
        {
            CornerRadius = ControlRadius,
            Background = SubtleBg,
            BorderBrush = CardBorder,
            BorderThickness = new Thickness(1),
            Padding = new Thickness(2),
            Child = panel,
        };
    }

}
