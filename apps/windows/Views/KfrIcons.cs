using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;

namespace KenFutRemote.WinUI.Views;

internal static class KfrIcons
{
    internal const string Power = "\uE708";
    internal const string StreamEngine = "\uE7F8";
    internal const string Host = "\uE977";

    private static readonly Dictionary<string, SvgImageSource> Brands = [];

    public static Border PlatformBadge(DevicePlatform platform, double size)
    {
        string asset = platform switch
        {
            DevicePlatform.Macos or DevicePlatform.Ios => "apple",
            DevicePlatform.Linux => "linux",
            DevicePlatform.Android => "android",
            DevicePlatform.HarmonyOs => "harmonyos",
            _ => "windows",
        };
        if (!Brands.TryGetValue(asset, out var source))
            Brands[asset] = source = new SvgImageSource(new Uri($"ms-appx:///Assets/Brands/{asset}.svg"));

        var badge = new Border
        {
            Width = size, Height = size,
            CornerRadius = UiFactory.RowRadius,
            Background = UiFactory.BrandBadgeBg,
            BorderBrush = UiFactory.CardBorder,
            BorderThickness = new Thickness(1),
            Child = new Image
            {
                Source = source, Stretch = Stretch.Uniform,
                Width = size * 0.56, Height = size * 0.56,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        ToolTipService.SetToolTip(badge, platform.DisplayName());
        return badge;
    }
}
