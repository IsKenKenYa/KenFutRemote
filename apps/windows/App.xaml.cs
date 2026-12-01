// KenFutRemote Windows Native Shell (AGPL-3.0-only)

using Microsoft.UI.Xaml;

namespace KenFutRemote.WinUI;

public partial class App : Application
{
    private Window? _mainWindow;

    public App()
    {
        InitializeComponent();
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        _mainWindow = new MainWindow();
        _mainWindow.Activate();
    }
}
