// KenFutRemote Windows Native Shell (AGPL-3.0-only)

using Microsoft.UI.Xaml;
using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI;

public partial class App : Application
{
    private Window? _mainWindow;

    public App()
    {
        InitializeComponent();
    }

    protected override async void OnLaunched(LaunchActivatedEventArgs args)
    {
        var shell = await Task.Run(() => new AppShellController());
        _mainWindow = new MainWindow(shell);
        _mainWindow.Activate();
    }
}
