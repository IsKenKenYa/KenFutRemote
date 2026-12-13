using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace KenFutRemote.WinUI.Views;

internal static class AssemblySettingsView
{
    private const string InstallLabel = "一键下载并初始化组件";
    private static readonly string[] EngineKeys =
        [KfrRdPreferredEngine.Auto, KfrRdPreferredEngine.ApolloMoonlight, KfrRdPreferredEngine.RustDesk];

    internal static FrameworkElement Build(KfrRdBridgeClient bridge)
    {
        var engine = new ComboBox
        {
            ItemsSource = new[] { "自动优选", "高刷低延迟", "兼容模式" },
            IsEnabled = false,
        };
        AutomationProperties.SetName(engine, "优先引擎");
        var apollo = UiFactory.SettingsToggle(false);
        AutomationProperties.SetName(apollo, "Apollo/Sunshine 宿主");
        var apolloCard = UiFactory.SettingsCard(KfrIcons.Host, "Apollo/Sunshine 宿主",
            "支持高刷 HDR，虚拟屏需 Apollo 支持。", apollo);
        apolloCard.Visibility = Visibility.Collapsed;
        var summary = UiFactory.Caption("正在读取引擎状态…");
        var install = UiFactory.PrimaryButton(InstallLabel);
        install.Visibility = Visibility.Collapsed;
        var error = UiFactory.Caption("", UiFactory.DangerRed);
        error.Visibility = Visibility.Collapsed;
        var panel = new StackPanel { Spacing = 4 };
        panel.Children.Add(UiFactory.SettingsCard(KfrIcons.StreamEngine, "优先引擎", null, engine));
        panel.Children.Add(summary);
        panel.Children.Add(apolloCard);
        panel.Children.Add(install);
        panel.Children.Add(error);

        int savedIndex = -1;
        KfrRdSidecarStatus? host = null;
        bool needsInstall = false;
        bool installFailed = false;
        bool installing = false;
        bool busy = false;

        void SetError(string? message)
        {
            error.Text = message ?? "";
            error.Visibility = message is null ? Visibility.Collapsed : Visibility.Visible;
        }

        void RestoreControls()
        {
            engine.SelectedIndex = savedIndex;
            engine.IsEnabled = savedIndex >= 0;
            apollo.IsOn = host?.Running == true;
            apollo.IsEnabled = host?.Available == true;
            apolloCard.Visibility = apollo.IsEnabled ? Visibility.Visible : Visibility.Collapsed;
            install.Content = installFailed ? "重试" : InstallLabel;
            install.Visibility = needsInstall || installFailed ? Visibility.Visible : Visibility.Collapsed;
            install.IsEnabled = true;
            busy = false;
        }

        void ApplyStatus(KfrRdAssemblyStatus status)
        {
            host = status.Apollo;
            needsInstall = !host.Available || !status.EasyTier.Available;
            string moonlight = status.MoonlightAvailable ? "已就绪" : "不可用";
            string easyTier = status.EasyTier.Running ? "已运行" : status.EasyTier.Available ? "未运行" : "未安装";
            summary.Text = $"Moonlight 内核 {moonlight} · EasyTier P2P {easyTier}";
            summary.Visibility = Visibility.Visible;
        }

        async Task UpdateAsync(Func<Task> change)
        {
            if (busy) return;
            busy = true;
            engine.IsEnabled = apollo.IsEnabled = install.IsEnabled = false;
            SetError(null);
            try { await change(); }
            catch (KfrRdBridgeException ex)
            {
                if (host is null) summary.Visibility = Visibility.Collapsed;
                SetError(ex.Message);
            }
            finally { RestoreControls(); }
        }

        panel.Loaded += async (_, _) => await UpdateAsync(async () =>
        {
            var preferred = await bridge.GetPreferredEngineAsync();
            var status = await bridge.GetAssemblyStatusAsync();
            savedIndex = Array.IndexOf(EngineKeys, preferred.Engine);
            ApplyStatus(status);
            if (savedIndex < 0) SetError("无法识别优先引擎，请检查连接组件版本。");
        });

        install.Click += async (_, _) => await UpdateAsync(async () =>
        {
            var dispatcher = panel.DispatcherQueue;
            installing = true;
            install.Content = "正在准备 · 0%";
            try
            {
                ApplyStatus(await bridge.InstallAssemblyComponentsAsync((percent, message) =>
                    dispatcher.TryEnqueue(() =>
                    {
                        if (installing) install.Content = $"{message} · {percent}%";
                    })));
                installFailed = false;
            }
            catch (KfrRdBridgeException)
            {
                installFailed = true;
                throw;
            }
            finally { installing = false; }
        });

        engine.SelectionChanged += async (_, _) =>
        {
            if (busy || engine.SelectedIndex < 0 || engine.SelectedIndex == savedIndex) return;
            string requested = EngineKeys[engine.SelectedIndex];
            await UpdateAsync(async () =>
            {
                var result = await bridge.SetPreferredEngineAsync(requested);
                int index = Array.IndexOf(EngineKeys, result.Engine);
                if (index < 0) throw new KfrRdBridgeException("无法识别优先引擎，请检查连接组件版本。");
                savedIndex = index;
            });
        };
        apollo.Toggled += async (_, _) =>
        {
            if (busy || host is not { Available: true } || apollo.IsOn == host.Running) return;
            bool enabled = apollo.IsOn;
            await UpdateAsync(async () => host = (await bridge.SetApolloHostEnabledAsync(enabled)).Apollo);
        };
        return panel;
    }
}
