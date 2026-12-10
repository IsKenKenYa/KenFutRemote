using System.Text;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace KenFutRemote.WinUI.Views;

internal sealed class TerminalSessionView : Grid
{
    private const int ScrollbackSize = 16_384;
    private const int CellWidth = 8;
    private const int CellHeight = 17;

    private readonly KfrRdBridgeClient _bridge;
    private readonly ulong _session;
    private readonly Decoder _decoder = Encoding.UTF8.GetDecoder();
    private readonly StringBuilder _scrollback = new();
    private readonly TextBlock _status = UiFactory.Caption("正在打开远端终端…");
    private readonly TextBox _output = new()
    {
        IsReadOnly = true,
        AcceptsReturn = true,
        TextWrapping = TextWrapping.Wrap,
        FontFamily = new FontFamily("Cascadia Mono, Consolas"),
        FontSize = 13,
    };
    private readonly TextBox _input = new() { PlaceholderText = "输入远端命令" };
    private readonly Button _send;
    private readonly Button _close;
    private readonly DispatcherTimer _refresh = new() { Interval = TimeSpan.FromMilliseconds(80) };
    private int _terminalId;
    private bool _opening = true;
    private bool _openSubmitted;
    private bool _ready;
    private bool _busy;
    private bool _requestClose;
    private bool _dirty;
    private (int Cols, int Rows) _sentSize;

    internal TerminalSessionView(KfrRdBridgeClient bridge, ulong session, string deviceName)
    {
        _bridge = bridge;
        _session = session;

        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Children.Add(new StackPanel
        {
            Spacing = 4, Margin = new Thickness(0, 0, 0, 8),
            Children = { UiFactory.Title(deviceName, 16), _status },
        });
        SetRow(_output, 1);
        Children.Add(_output);

        var bar = new Grid { ColumnSpacing = 8, Margin = new Thickness(0, 8, 0, 0) };
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        _send = UiFactory.PrimaryButton("发送", async (_, _) => await SendInputAsync());
        _close = UiFactory.SecondaryButton("关闭终端", async (_, _) => await CloseAsync());
        _input.KeyDown += async (_, args) =>
        {
            if (args.Key != VirtualKey.Enter || !_send.IsEnabled) return;
            args.Handled = true;
            await SendInputAsync();
        };
        _input.TextChanged += (_, _) => UpdateButtons();
        SetColumn(_send, 1);
        SetColumn(_close, 2);
        bar.Children.Add(_input);
        bar.Children.Add(_send);
        bar.Children.Add(_close);
        SetRow(bar, 2);
        Children.Add(bar);
        UpdateButtons();

        _refresh.Tick += OnRefresh;
        Loaded += async (_, _) => await OpenAsync();
        Unloaded += (_, _) => _refresh.Stop();
    }

    private async Task OpenAsync()
    {
        if (_terminalId != 0) return;
        _terminalId = 1;
        var (cols, rows) = GridSize();
        _sentSize = (cols, rows);
        _refresh.Start();
        bool submitted = await SendAsync("open", new { terminal_id = _terminalId, cols, rows });
        if (!submitted)
        {
            _opening = false;
            _refresh.Stop();
        }
        else if (_opening || _ready)
        {
            _openSubmitted = true;
            if (_opening) _status.Text = "已请求打开终端，等待远端响应。";
        }
        UpdateButtons();
    }

    internal void ApplyEvent(KfrRdEvent message)
    {
        if (message.Handle != _session || message.TerminalId != _terminalId || _terminalId == 0) return;
        if (!string.IsNullOrEmpty(message.Error))
        {
            _status.Text = message.Error;
            if (_opening) _opening = _openSubmitted = false;
        }
        if (message.TerminalBytes is { } bytes)
        {
            for (int offset = 0; offset < bytes.Length;)
            {
                int length = Math.Min(ScrollbackSize, bytes.Length - offset);
                AppendOutput(bytes.AsSpan(offset, length), flush: false);
                offset += length;
            }
        }

        if (message.Closed == true)
        {
            AppendOutput([], flush: true);
            _opening = _ready = _requestClose = _openSubmitted = false;
            _refresh.Stop();
            RefreshOutput();
            if (string.IsNullOrEmpty(message.Error)) _status.Text = "远端终端已关闭。";
        }
        else if (_opening && message.Closed == false && string.IsNullOrEmpty(message.Error))
        {
            _opening = false;
            _ready = true;
            _status.Text = "远端终端已连接。";
        }
        UpdateButtons();
    }

    private void AppendOutput(ReadOnlySpan<byte> bytes, bool flush)
    {
        Span<char> chars = new char[bytes.Length + 4];
        int count = _decoder.GetChars(bytes, chars, flush);
        if (count == 0) return;
        _scrollback.Append(chars[..count]);
        if (_scrollback.Length > ScrollbackSize)
        {
            int remove = _scrollback.Length - ScrollbackSize;
            if (char.IsLowSurrogate(_scrollback[remove])) remove++;
            _scrollback.Remove(0, remove);
        }
        _dirty = true;
    }

    private async void OnRefresh(object? sender, object args)
    {
        RefreshOutput();
        if (!_openSubmitted || _busy || _requestClose) return;
        var (cols, rows) = GridSize();
        if ((cols, rows) == _sentSize) return;
        _sentSize = (cols, rows);
        await SendAsync("resize", new { terminal_id = _terminalId, cols, rows });
    }

    private void RefreshOutput()
    {
        if (!_dirty) return;
        bool atEnd = _output.SelectionStart + _output.SelectionLength == _output.Text.Length;
        _output.Text = _scrollback.ToString();
        if (atEnd) _output.Select(_output.Text.Length, 0);
        _dirty = false;
    }

    private (int Cols, int Rows) GridSize() =>
        (Math.Clamp((int)_output.ActualWidth / CellWidth, 20, 500),
         Math.Clamp((int)_output.ActualHeight / CellHeight, 5, 200));

    private async Task SendInputAsync()
    {
        if (!_send.IsEnabled) return;
        string line = _input.Text;
        if (await SendAsync("input", new { terminal_id = _terminalId, data = line + "\r" }))
            _input.Text = "";
    }

    private async Task CloseAsync()
    {
        if (!_close.IsEnabled) return;
        _requestClose = true;
        _status.Text = "正在关闭远端终端…";
        if (!await SendAsync("close", new { terminal_id = _terminalId })) _requestClose = false;
        UpdateButtons();
    }

    private async Task<bool> SendAsync(string operation, object parameters)
    {
        _busy = true;
        UpdateButtons();
        try
        {
            await Task.Run(() => _bridge.TerminalCall(_session, operation, parameters));
            return true;
        }
        catch (KfrRdBridgeException error)
        {
            _status.Text = error.Message;
            return false;
        }
        finally
        {
            _busy = false;
            UpdateButtons();
        }
    }

    private void UpdateButtons()
    {
        _input.IsEnabled = _openSubmitted && !_requestClose && !_busy;
        _send.IsEnabled = _input.IsEnabled && _input.Text.Length > 0;
        _close.IsEnabled = _input.IsEnabled;
    }
}
