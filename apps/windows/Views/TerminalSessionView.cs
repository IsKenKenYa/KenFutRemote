// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Independent WinUI 3 remote PTY terminal panel backed by `:52888` `kfr-sidecar-v1`.

using System;
using System.Threading;
using System.Threading.Tasks;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KenFutRemote.WinUI.Views;

public sealed class TerminalSessionView : Grid, IDisposable
{
    private readonly SidecarSessionContext? _remoteCtx;
    private readonly TextBox _outputBox;
    private readonly TextBox _inputBox;
    private readonly Button _runButton;
    private IntPtr _ptyHandle = IntPtr.Zero;
    private CancellationTokenSource? _pollCts;

    public TerminalSessionView(string deviceName, SidecarSessionContext? remoteCtx)
    {
        _remoteCtx = remoteCtx;
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        var header = new TextBlock
        {
            Text = $"远程终端 · {deviceName}（kfr-sidecar-v1 PTY）",
            FontSize = 15,
            FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
            Margin = new Thickness(12, 10, 12, 8),
        };
        SetRow(header, 0);
        Children.Add(header);

        _outputBox = new TextBox
        {
            IsReadOnly = true,
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap,
            FontFamily = new FontFamily("Cascadia Mono, Consolas"),
            FontSize = 12.5,
            Text = $"[{deviceName}] 正在通过 :52888 建立远端 PTY 会话…\r\n",
            Margin = new Thickness(12, 0, 12, 8),
        };
        SetRow(_outputBox, 1);
        Children.Add(_outputBox);

        var bar = new Grid { ColumnSpacing = 8, Margin = new Thickness(12, 0, 12, 12) };
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        _inputBox = new TextBox { PlaceholderText = "输入远端命令并回车或点击发送" };
        _runButton = new Button { Content = "发送", IsEnabled = false };
        _runButton.Click += OnSendClick;
        SetColumn(_inputBox, 0);
        SetColumn(_runButton, 1);
        bar.Children.Add(_inputBox);
        bar.Children.Add(_runButton);
        SetRow(bar, 2);
        Children.Add(bar);

        Unloaded += (_, _) => Dispose();
        _ = ConnectPtyAsync();
    }

    private async Task ConnectPtyAsync()
    {
        if (_remoteCtx is null)
        {
            _outputBox.Text += "[错误] 缺少远端会话凭据，无法启动远端 PTY。\r\n";
            return;
        }
        IntPtr handle = await Task.Run(() => KfrSidecarClient.OpenPty(_remoteCtx, 120, 36));
        if (handle == IntPtr.Zero)
        {
            _outputBox.Text += "[错误] 远端拒绝或无法启动 PTY（请检查控制权限与连接状态）。\r\n";
            return;
        }
        _ptyHandle = handle;
        _runButton.IsEnabled = true;
        _outputBox.Text += $"[远端 PTY] 已连接 {_remoteCtx.Endpoint}\r\n";
        _pollCts = new CancellationTokenSource();
        var token = _pollCts.Token;
        _ = Task.Run(() =>
        {
            while (!token.IsCancellationRequested)
            {
                var poll = KfrSidecarClient.PollPty(handle, 120);
                if (poll is null || !poll.Ok) break;
                if (!string.IsNullOrEmpty(poll.Output))
                {
                    string chunk = poll.Output;
                    DispatcherQueue.TryEnqueue(() => _outputBox.Text += chunk);
                }
                if (poll.Exited)
                {
                    int code = poll.ExitCode ?? 0;
                    DispatcherQueue.TryEnqueue(() =>
                    {
                        _outputBox.Text += $"\r\n[远端 PTY 已退出，退出码: {code}]\r\n";
                        _runButton.IsEnabled = false;
                    });
                    break;
                }
            }
        }, token);
    }

    private void OnSendClick(object sender, RoutedEventArgs e)
    {
        string cmd = _inputBox.Text;
        if (string.IsNullOrWhiteSpace(cmd) || _ptyHandle == IntPtr.Zero) return;
        _inputBox.Text = "";
        IntPtr h = _ptyHandle;
        _ = Task.Run(() => KfrSidecarClient.WritePty(h, cmd + "\n"));
    }

    public void Dispose()
    {
        _pollCts?.Cancel();
        _pollCts?.Dispose();
        _pollCts = null;
        IntPtr h = Interlocked.Exchange(ref _ptyHandle, IntPtr.Zero);
        if (h != IntPtr.Zero)
        {
            _ = Task.Run(() => KfrSidecarClient.ClosePty(h));
        }
    }
}
