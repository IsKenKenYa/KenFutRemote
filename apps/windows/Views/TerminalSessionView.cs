using System.Text;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.System;
using Windows.UI.Core;

namespace KenFutRemote.WinUI.Views;

internal sealed class TerminalSessionView : Grid
{
    private const int ScrollbackSize = 262_144;
    private const int DecodeChunkSize = 16_384;
    private const int CellWidth = 8;
    private const int CellHeight = 17;

    private readonly KfrRdBridgeClient _bridge;
    private readonly ulong _session;
    private readonly Decoder _decoder = Encoding.UTF8.GetDecoder();
    private readonly StringBuilder _scrollback = new();
    private enum EscapeState { Text, Escape, Csi, ControlString, ControlStringEscape }
    private EscapeState _escapeState;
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
    private readonly Button _interrupt;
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
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        _send = UiFactory.PrimaryButton("发送", async (_, _) => await SendInputAsync());
        _interrupt = UiFactory.SecondaryButton("Ctrl+C", async (_, _) => await SendInputAsync("\x03", includeText: false));
        _close = UiFactory.SecondaryButton("关闭终端", async (_, _) => await CloseAsync());
        _input.PreviewKeyDown += async (_, args) =>
        {
            bool interrupt = args.Key == VirtualKey.C &&
                (InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Control) & CoreVirtualKeyStates.Down) != 0;
            if (!interrupt && args.Key is not (VirtualKey.Enter or VirtualKey.Tab)) return;
            args.Handled = true;
            if (args.KeyStatus.WasKeyDown) return;
            if (interrupt) await SendInputAsync("\x03", includeText: false);
            else await SendInputAsync(args.Key == VirtualKey.Tab ? "\t" : "\r");
        };
        SetColumn(_send, 1);
        SetColumn(_interrupt, 2);
        SetColumn(_close, 3);
        bar.Children.Add(_input);
        bar.Children.Add(_send);
        bar.Children.Add(_interrupt);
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
                int length = Math.Min(DecodeChunkSize, bytes.Length - offset);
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
        int previousLength = _scrollback.Length;
        foreach (char character in chars[..count])
        {
            switch (_escapeState)
            {
                case EscapeState.Text:
                    if (character == '\x1b') _escapeState = EscapeState.Escape;
                    else if (character == '\u009b') _escapeState = EscapeState.Csi;
                    else if (character is '\u0090' or '\u009d' or '\u009e' or '\u009f') _escapeState = EscapeState.ControlString;
                    else if (character is '\r' or '\n' or '\t' || !char.IsControl(character)) _scrollback.Append(character);
                    break;
                case EscapeState.Escape:
                    if (character == '[') _escapeState = EscapeState.Csi;
                    else if (character is ']' or 'P' or 'X' or '^' or '_') _escapeState = EscapeState.ControlString;
                    else if (character is not ('\x1b' or (>= ' ' and <= '/'))) _escapeState = EscapeState.Text;
                    break;
                case EscapeState.Csi:
                    if (character == '\x1b') _escapeState = EscapeState.Escape;
                    else if (character is >= '@' and <= '~' or '\x18' or '\x1a') _escapeState = EscapeState.Text;
                    break;
                case EscapeState.ControlString:
                    if (character == '\x1b') _escapeState = EscapeState.ControlStringEscape;
                    else if (character is '\a' or '\u009c' or '\x18' or '\x1a') _escapeState = EscapeState.Text;
                    break;
                case EscapeState.ControlStringEscape:
                    if (character is '\\' or '\a' or '\u009c') _escapeState = EscapeState.Text;
                    else if (character != '\x1b') _escapeState = EscapeState.ControlString;
                    break;
            }
        }
        if (previousLength == _scrollback.Length) return;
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

    private async Task SendInputAsync(string suffix = "\r", bool includeText = true)
    {
        if (!_send.IsEnabled) return;
        string line = _input.Text;
        string data = includeText ? line + suffix : suffix;
        if (await SendAsync("input", new { terminal_id = _terminalId, data }) &&
            _input.Text.StartsWith(line, StringComparison.Ordinal))
        {
            _input.Text = _input.Text[line.Length..];
            _input.Select(_input.Text.Length, 0);
        }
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
        _input.IsEnabled = _ready && _openSubmitted && !_requestClose;
        _send.IsEnabled = _interrupt.IsEnabled = _close.IsEnabled = _input.IsEnabled && !_busy;
    }
}
