// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Independent WinUI 3 remote PTY terminal panel backed by `:52888` `kfr-sidecar-v1`.

using System;
using System.Threading;
using System.Threading.Tasks;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace KenFutRemote.WinUI.Views;

public sealed class TerminalSessionView : Grid, IDisposable
{
    private readonly SidecarSessionContext? _remoteCtx;
    private readonly TextBox _outputBox;
    private readonly TextBox _inputBox;
    private readonly Button _runButton;
    private readonly object _handleLock = new();
    private readonly ManualResetEventSlim _opsIdle = new(true);
    private int _activeOps;
    private bool _disposed;
    private IntPtr _ptyHandle = IntPtr.Zero;
    private CancellationTokenSource? _pollCts;
    private Task? _pollTask;

    public TerminalSessionView(string deviceName, SidecarSessionContext? remoteCtx, Action? restoreVideoFocus = null)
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
            Text = $"正在连接 {deviceName} 的终端…\r\n",
            Margin = new Thickness(12, 0, 12, 8),
        };
        SetRow(_outputBox, 1);
        Children.Add(_outputBox);

        var bar = new Grid { ColumnSpacing = 8, Margin = new Thickness(12, 0, 12, 12) };
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        _inputBox = new TextBox { PlaceholderText = "输入远端命令并回车或点击发送" };
        _inputBox.KeyDown += OnInputKeyDown;
        _runButton = new Button { Content = "发送", IsEnabled = false };
        UiFactory.KeepVideoFocus(_runButton, restoreVideoFocus);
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
            _outputBox.Text += "连接失败。请先建立远端直连会话。\r\n";
            return;
        }
        IntPtr handle = await Task.Run(() => KfrSidecarClient.OpenPty(_remoteCtx, 120, 36));
        if (handle == IntPtr.Zero)
        {
            _outputBox.Text += "无法启动远端终端。请检查控制权限与连接状态。\r\n";
            return;
        }
        bool closed;
        lock (_handleLock)
        {
            closed = _disposed;
            if (!closed) _ptyHandle = handle;
        }
        if (closed)
        {
            await Task.Run(() => KfrSidecarClient.ClosePty(handle));
            return;
        }
        _runButton.IsEnabled = true;
        _outputBox.Text += $"已连接 {_remoteCtx.Endpoint}\r\n";
        _pollCts = new CancellationTokenSource();
        var token = _pollCts.Token;
        _pollTask = Task.Run(() =>
        {
            while (!token.IsCancellationRequested)
            {
                IntPtr h = AcquireHandle();
                if (h == IntPtr.Zero) break;
                SidecarPtyPollDto? poll;
                try { poll = KfrSidecarClient.PollPty(h, 120); }
                finally { ReleaseHandle(); }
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

    private IntPtr AcquireHandle()
    {
        lock (_handleLock)
        {
            if (_disposed || _ptyHandle == IntPtr.Zero) return IntPtr.Zero;
            if (++_activeOps == 1) _opsIdle.Reset();
            return _ptyHandle;
        }
    }

    private void ReleaseHandle()
    {
        lock (_handleLock)
        {
            if (_activeOps > 0 && --_activeOps == 0) _opsIdle.Set();
        }
    }

    private void OnInputKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter && _runButton.IsEnabled)
        {
            e.Handled = true;
            OnSendClick(sender, e);
        }
    }

    private void OnSendClick(object sender, RoutedEventArgs e)
    {
        string cmd = _inputBox.Text;
        if (string.IsNullOrWhiteSpace(cmd)) return;
        _inputBox.Text = "";
        _ = Task.Run(() =>
        {
            IntPtr h = AcquireHandle();
            if (h == IntPtr.Zero) return;
            // 发送 CR（\r）同时兼容 Unix PTY（ICRNL）与 Windows ConPTY。
            try { KfrSidecarClient.WritePty(h, cmd + "\r"); }
            finally { ReleaseHandle(); }
        });
    }

    public void Dispose()
    {
        IntPtr toClose;
        lock (_handleLock)
        {
            if (_disposed) return;
            _disposed = true;
            toClose = _ptyHandle;
            _ptyHandle = IntPtr.Zero;
        }
        _pollCts?.Cancel();
        var pollTask = _pollTask;
        _pollTask = null;
        if (toClose != IntPtr.Zero)
        {
            _ = Task.Run(async () =>
            {
                if (pollTask is not null)
                {
                    try { await pollTask; } catch { /* ignore cancellation */ }
                }
                _opsIdle.Wait();
                KfrSidecarClient.ClosePty(toClose);
                _opsIdle.Dispose();
                _pollCts?.Dispose();
                _pollCts = null;
            });
        }
    }
}
