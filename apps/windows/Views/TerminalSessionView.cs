using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.ApplicationModel.DataTransfer;
using Windows.Foundation;
using Windows.System;
using Windows.UI;
using Windows.UI.Core;

namespace KenFutRemote.WinUI.Views;

internal sealed class TerminalSessionView : Grid
{
    private const int TerminalId = 1;
    private const int MaxPendingInput = 262_144;
    // JSON 最多为每个 UTF-16 字符使用六个字节。为 64 KiB RPC 的字段预留空间。
    private const int InputChunkSize = 10_000;
    private const int MaxPendingOutput = 8 * 1024 * 1024;
    private const int OutputSlice = 256;
    private const int ParseBudgetMs = 3;
    private const int FrameBudgetMs = 9;
    private static readonly FontFamily TerminalFont = new("Consolas");
    private static readonly string[] FunctionKeys =
    [
        "\x1bOP", "\x1bOQ", "\x1bOR", "\x1bOS", "\x1b[15~", "\x1b[17~",
        "\x1b[18~", "\x1b[19~", "\x1b[20~", "\x1b[21~", "\x1b[23~", "\x1b[24~",
    ];
    private readonly record struct PaintedRow(Canvas Visual, VtTerminalScreen.Row? Source = null, int Revision = 0);
    private sealed class RowPaint(VtTerminalScreen.Row source, int length, int index)
    {
        internal readonly VtTerminalScreen.Row Source = source;
        internal readonly int Revision = source.Revision;
        internal readonly VtTerminalScreen.Cell[] Cells = source.Cells.AsSpan(0, length).ToArray();
        internal readonly Canvas Visual = new() { IsHitTestVisible = false };
        internal readonly int Index = index;
        internal int Column;
    }

    private readonly KfrRdBridgeClient _bridge;
    private readonly ulong _session;
    private readonly Canvas _viewport = new() { IsTabStop = true };
    private readonly RectangleGeometry _clip = new();
    private readonly Rectangle _cursor = new() { IsHitTestVisible = false, Visibility = Visibility.Collapsed };
    private readonly VtTerminalScreen _screen = new(80, 24);
    private readonly Queue<byte[]> _output = new();
    private readonly StringBuilder _input = new();
    private readonly List<PaintedRow> _rows = [];
    private RowPaint? _painting;
    private readonly Dictionary<int, SolidColorBrush> _brushes = [];
    private readonly TextBlock _status = UiFactory.Caption("正在打开远端终端…");
    private readonly Button _interrupt;
    private readonly Button _paste;
    private readonly Button _close;
    private readonly DispatcherTimer _refresh = new() { Interval = TimeSpan.FromMilliseconds(33) };
    private readonly double _cellWidth, _cellHeight;
    private int _outputOffset, _outputBytes, _historyOffset, _paintRow;
    private bool _loaded, _opening = true, _openSubmitted, _ready, _sending, _requestClose, _closeSubmitted, _closed;
    private bool _flushOutput, _outputOverflow, _resizeRequested, _paintPending = true;
    private char _highSurrogate;
    private (int Cols, int Rows) _sentSize, _desiredSize;

    internal TerminalSessionView(KfrRdBridgeClient bridge, ulong session, string deviceName)
    {
        _bridge = bridge;
        _session = session;

        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        var bar = new Grid { ColumnSpacing = 8, Margin = new Thickness(0, 0, 0, 8) };
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        bar.Children.Add(new StackPanel { Spacing = 4, Children = { UiFactory.Title(deviceName, 16), _status } });
        _interrupt = UiFactory.SecondaryButton("Ctrl+C", (_, _) =>
        {
            QueueInput("\x03");
            _viewport.Focus(FocusState.Programmatic);
        });
        _paste = UiFactory.SecondaryButton("粘贴", async (_, _) => await PasteAsync());
        _close = UiFactory.SecondaryButton("关闭终端", (_, _) => RequestClose());
        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center,
            Children = { _interrupt, _paste, _close },
        };
        SetColumn(actions, 1);
        bar.Children.Add(actions);
        Children.Add(bar);

        const int MeasureColumns = 64;
        var measure = CreateText(new string('M', MeasureColumns));
        measure.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
        _cellWidth = measure.DesiredSize.Width / MeasureColumns;
        _cellHeight = Math.Ceiling(measure.DesiredSize.Height);
        _viewport.Background = Brush(VtTerminalScreen.DefaultBackground);
        _viewport.Clip = _clip;
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(_viewport, "远端终端");
        SetRow(_viewport, 1);
        Children.Add(_viewport);
        _cursor.Width = _cellWidth;
        _cursor.Height = 2;
        _cursor.Fill = Brush(VtTerminalScreen.DefaultForeground);
        Canvas.SetZIndex(_cursor, 1);
        _viewport.Children.Add(_cursor);
        _viewport.PointerPressed += (_, _) => _viewport.Focus(FocusState.Pointer);
        _viewport.PointerWheelChanged += (_, args) =>
        {
            int delta = args.GetCurrentPoint(_viewport).Properties.MouseWheelDelta;
            ScrollHistory(Math.Sign(delta) * 3);
            args.Handled = true;
        };
        _viewport.PreviewKeyDown += OnKeyDown;
        _viewport.CharacterReceived += OnCharacterReceived;
        _viewport.LostFocus += (_, _) => _highSurrogate = '\0';
        _viewport.SizeChanged += (_, args) =>
        {
            _clip.Rect = new Rect(0, 0, args.NewSize.Width, args.NewSize.Height);
            MeasureViewport();
        };
        _refresh.Tick += OnRefresh;
        Loaded += async (_, _) =>
        {
            _loaded = true;
            _refresh.Start();
            MeasureViewport();
            await OpenAsync();
        };
        Unloaded += (_, _) =>
        {
            _loaded = false;
            _refresh.Stop();
            _input.Clear();
        };
        UpdateButtons();
    }

    private async Task OpenAsync()
    {
        if (_openSubmitted || !_opening) return;
        var (cols, rows) = _desiredSize;
        _screen.Resize(cols, rows);
        _sentSize = (cols, rows);
        _openSubmitted = true;
        _sending = true;
        _status.Text = "已请求打开终端，等待远端响应。";
        if (!await SendAsync("open", new { terminal_id = TerminalId, cols, rows }))
        {
            _opening = _openSubmitted = false;
            _closed = _paintPending = true;
        }
        _sending = false;
        UpdateButtons();
        if (_input.Length > 0 || _requestClose) _ = SendPendingAsync();
    }

    internal void ApplyEvent(KfrRdEvent message)
    {
        if (message.Handle != _session || message.TerminalId != TerminalId || !_openSubmitted) return;
        if (!string.IsNullOrEmpty(message.Error))
        {
            _status.Text = message.Error;
            if (_opening)
            {
                _opening = _openSubmitted = false;
                _closed = _flushOutput = true;
            }
        }
        if (!_outputOverflow && message.TerminalBytes is { Length: > 0 } bytes)
        {
            if (bytes.Length > MaxPendingOutput - _outputBytes)
            {
                _outputOverflow = true;
                RequestClose();
                _status.Text = "终端输出超过处理上限，请重新打开终端。";
            }
            else
            {
                _output.Enqueue(bytes);
                _outputBytes += bytes.Length;
            }
        }
        if (message.Closed == true)
        {
            _opening = _ready = _openSubmitted = _requestClose = false;
            _closed = _flushOutput = true;
            _input.Clear();
            if (!_outputOverflow && string.IsNullOrEmpty(message.Error)) _status.Text = "远端终端已关闭。";
        }
        else if (_opening && message.Closed == false && string.IsNullOrEmpty(message.Error))
        {
            _opening = false;
            _ready = true;
            if (!_requestClose)
            {
                _status.Text = "远端终端已连接。";
                _viewport.Focus(FocusState.Programmatic);
            }
        }
        UpdateButtons();
    }

    private void OnRefresh(object? sender, object args)
    {
        long start = Stopwatch.GetTimestamp();
        if (_resizeRequested)
        {
            _resizeRequested = false;
            _screen.Resize(_desiredSize.Cols, _desiredSize.Rows);
            _painting = null;
            _paintPending = true;
        }
        while (_output.TryPeek(out var data) && Stopwatch.GetElapsedTime(start).TotalMilliseconds < ParseBudgetMs)
        {
            int length = Math.Min(OutputSlice, data.Length - _outputOffset);
            _screen.Append(data.AsSpan(_outputOffset, length));
            _outputOffset += length;
            _paintPending = true;
            if (_outputOffset == data.Length)
            {
                _output.Dequeue();
                _outputBytes -= data.Length;
                _outputOffset = 0;
            }
        }
        if (_output.Count == 0 && _flushOutput)
        {
            _screen.Append([], flush: true);
            _flushOutput = false;
            _paintPending = true;
        }
        if (_paintPending) Paint(start);
        if (_closed && _output.Count == 0 && !_paintPending) _refresh.Stop();
        if (!_sending && _ready && _sentSize != _desiredSize)
            _ = SendPendingAsync(allowResize: true);
    }

    private void MeasureViewport()
    {
        var size = (_viewport.ActualWidth > 0 ? Math.Clamp((int)(_viewport.ActualWidth / _cellWidth), 1, 500) : 80,
            _viewport.ActualHeight > 0 ? Math.Clamp((int)(_viewport.ActualHeight / _cellHeight), 1, 200) : 24);
        if (size == _desiredSize) return;
        _desiredSize = size;
        _resizeRequested = true;
        if (_loaded && !_refresh.IsEnabled) _refresh.Start();
    }

    private void Paint(long start)
    {
        int offset = Math.Min(_historyOffset, _screen.ScrollbackCount);
        if (offset != _historyOffset)
        {
            _historyOffset = offset;
            _painting = null;
        }
        while (_rows.Count > _screen.Rows)
        {
            _viewport.Children.Remove(_rows[^1].Visual);
            _rows.RemoveAt(_rows.Count - 1);
        }
        while (_rows.Count < _screen.Rows)
        {
            var row = new Canvas { IsHitTestVisible = false };
            Canvas.SetTop(row, _rows.Count * _cellHeight);
            _viewport.Children.Add(row);
            _rows.Add(new PaintedRow(row));
        }

        _paintRow %= _rows.Count;
        bool repaint = false;
        for (int checkedRows = 0; checkedRows < _rows.Count; checkedRows++)
        {
            if (Stopwatch.GetElapsedTime(start).TotalMilliseconds >= FrameBudgetMs) return;
            if (_painting is null)
            {
                var line = _screen.ViewRow(_paintRow, _historyOffset);
                var painted = _rows[_paintRow];
                if (!ReferenceEquals(painted.Source, line) || painted.Revision != line.Revision)
                    _painting = new RowPaint(line, Math.Min(line.Cells.Length, _screen.Cols), _paintRow);
            }
            if (_painting is { } painting)
            {
                while (painting.Column < painting.Cells.Length)
                {
                    if (Stopwatch.GetElapsedTime(start).TotalMilliseconds >= FrameBudgetMs) return;
                    painting.Column = PaintRun(painting.Visual, painting.Cells, painting.Column);
                }
                Canvas.SetTop(painting.Visual, painting.Index * _cellHeight);
                _viewport.Children.Remove(_rows[painting.Index].Visual);
                _viewport.Children.Add(painting.Visual);
                _rows[painting.Index] = new PaintedRow(painting.Visual, painting.Source, painting.Revision);
                repaint |= !ReferenceEquals(painting.Source, _screen.ViewRow(painting.Index, _historyOffset)) ||
                    painting.Revision != painting.Source.Revision;
                _painting = null;
            }
            _paintRow = (_paintRow + 1) % _rows.Count;
        }
        _paintPending = repaint;
        _cursor.Visibility = _historyOffset == 0 && !_closed && _screen.CursorVisible ? Visibility.Visible : Visibility.Collapsed;
        Canvas.SetLeft(_cursor, _screen.CursorColumn * _cellWidth);
        Canvas.SetTop(_cursor, (_screen.CursorRow + 1) * _cellHeight - _cursor.Height);
    }

    private int PaintRun(Canvas visual, ReadOnlySpan<VtTerminalScreen.Cell> cells, int column)
    {
        var cell = cells[column];
        var style = cell.Style;
        int next = Math.Min(cells.Length, column + Math.Max(1, (int)cell.Width));
        bool canJoin = cell.Width == 1 && IsSingleAscii(cell.Text);
        while (canJoin && next < cells.Length && cells[next].Style == style &&
            cells[next].Width == 1 && IsSingleAscii(cells[next].Text))
            next++;
        int background = style.Inverse ? style.Foreground : style.Background;
        if (background != VtTerminalScreen.DefaultBackground)
        {
            var fill = new Rectangle { Width = (next - column) * _cellWidth, Height = _cellHeight, Fill = Brush(background) };
            Canvas.SetLeft(fill, column * _cellWidth);
            visual.Children.Add(fill);
        }

        var text = new StringBuilder();
        foreach (var item in cells[column..next])
            if (item.Width != 0) text.Append(item.Text ?? " ");
        string glyphs = text.ToString();
        if (glyphs.Length > 0 && (style.Underline || !string.IsNullOrWhiteSpace(glyphs)))
        {
            var run = CreateText(glyphs);
            run.Foreground = Brush(style.Inverse ? style.Background : style.Foreground);
            run.FontWeight = style.Bold ? FontWeights.Bold : FontWeights.Normal;
            if (style.Underline) run.TextDecorations = Windows.UI.Text.TextDecorations.Underline;
            Canvas.SetLeft(run, column * _cellWidth);
            visual.Children.Add(run);
        }
        return next;
    }

    private static bool IsSingleAscii(string? text) => text is null || (text.Length == 1 && text[0] < 0x7f);

    private static TextBlock CreateText(string text) => new()
    {
        Text = text, FontFamily = TerminalFont, FontSize = 13, TextWrapping = TextWrapping.NoWrap,
        IsHitTestVisible = false, IsTextScaleFactorEnabled = false,
    };

    private SolidColorBrush Brush(int rgb)
    {
        if (_brushes.TryGetValue(rgb, out var existing)) return existing;
        var brush = new SolidColorBrush(Color.FromArgb(255, (byte)(rgb >> 16), (byte)(rgb >> 8), (byte)rgb));
        if (_brushes.Count < 256) _brushes.Add(rgb, brush);
        return brush;
    }

    private void ScrollHistory(int delta)
    {
        _historyOffset = Math.Clamp(_historyOffset + delta, 0, _screen.ScrollbackCount);
        _painting = null;
        _paintPending = true;
        if (_loaded && !_refresh.IsEnabled) _refresh.Start();
    }

    private async void OnKeyDown(object sender, KeyRoutedEventArgs args)
    {
        var key = args.Key;
        bool ctrl = IsKeyDown(VirtualKey.Control), shift = IsKeyDown(VirtualKey.Shift), alt = IsKeyDown(VirtualKey.Menu);
        if (ctrl && shift && key is VirtualKey.C or VirtualKey.V)
        {
            args.Handled = true;
            if (args.KeyStatus.WasKeyDown) return;
            if (key == VirtualKey.C) CopyViewport();
            else await PasteAsync();
            return;
        }
        if (shift && !ctrl && !alt && key is VirtualKey.PageUp or VirtualKey.PageDown)
        {
            args.Handled = true;
            ScrollHistory(key == VirtualKey.PageUp ? _screen.Rows : -_screen.Rows);
            return;
        }
        string cursorPrefix = _screen.ApplicationCursorKeys ? "\x1bO" : "\x1b[";
        string? input = key switch
        {
            VirtualKey.Up => cursorPrefix + "A", VirtualKey.Down => cursorPrefix + "B",
            VirtualKey.Right => cursorPrefix + "C", VirtualKey.Left => cursorPrefix + "D",
            VirtualKey.Home => cursorPrefix + "H", VirtualKey.End => cursorPrefix + "F",
            VirtualKey.Insert => "\x1b[2~", VirtualKey.Delete => "\x1b[3~",
            VirtualKey.PageUp => "\x1b[5~", VirtualKey.PageDown => "\x1b[6~",
            VirtualKey.Tab => shift ? "\x1b[Z" : "\t", VirtualKey.Enter => "\r",
            VirtualKey.Back => "\x7f", VirtualKey.Escape => "\x1b",
            >= VirtualKey.F1 and <= VirtualKey.F12 => FunctionKeys[(int)key - (int)VirtualKey.F1],
            >= VirtualKey.A and <= VirtualKey.Z when ctrl && !IsKeyDown(VirtualKey.RightMenu) =>
                ((char)(1 + (int)key - (int)VirtualKey.A)).ToString(),
            _ => null,
        };
        if (input is null && alt && !ctrl) input = TranslateAltKey(args);
        if (input is null) return;
        args.Handled = true;
        QueueInput(alt ? "\x1b" + input : input);
    }

    private static bool IsKeyDown(VirtualKey key) =>
        (InputKeyboardSource.GetKeyStateForCurrentThread(key) & CoreVirtualKeyStates.Down) != 0;

    private void OnCharacterReceived(UIElement sender, CharacterReceivedRoutedEventArgs args)
    {
        char c = args.Character;
        if (char.IsControl(c)) return;
        args.Handled = true;
        bool ctrl = IsKeyDown(VirtualKey.Control);
        bool alt = IsKeyDown(VirtualKey.Menu);
        if ((ctrl || alt) && !(ctrl && alt && IsKeyDown(VirtualKey.RightMenu))) return;
        if (char.IsHighSurrogate(c))
        {
            _highSurrogate = c;
            return;
        }
        string? text = char.IsLowSurrogate(c) ?
            (_highSurrogate == '\0' ? null : new string([_highSurrogate, c])) : c.ToString();
        _highSurrogate = '\0';
        if (text is not null) QueueInput(text);
    }

    private static string? TranslateAltKey(KeyRoutedEventArgs args)
    {
        Span<byte> state = stackalloc byte[256];
        Span<char> translated = stackalloc char[8];
        unsafe
        {
            fixed (byte* keys = state)
            fixed (char* text = translated)
            {
                if (!GetKeyboardState(keys))
                {
                    Trace.TraceWarning("无法读取终端键盘状态（{0}）。", Marshal.GetLastWin32Error());
                    return null;
                }
                state[(int)VirtualKey.Menu] = state[(int)VirtualKey.LeftMenu] = state[(int)VirtualKey.RightMenu] = 0;
                // 标志位 2 保留系统键盘状态，让后续组合键仍可生成字符。
                int length = ToUnicode((uint)args.Key, args.KeyStatus.ScanCode, keys, text, translated.Length, 4);
                return length > 0 ? new string(translated[..length]) : null;
            }
        }
    }

    private void CopyViewport()
    {
        var text = new StringBuilder();
        for (int row = 0; row < _screen.Rows; row++)
        {
            var cells = _screen.ViewRow(row, _historyOffset).Cells;
            int end = Math.Min(_screen.Cols, cells.Length);
            while (end > 0 && cells[end - 1].Text is null && cells[end - 1].Width != 0) end--;
            foreach (var cell in cells.AsSpan(0, end))
                if (cell.Width != 0) text.Append(cell.Text ?? " ");
            if (row < _screen.Rows - 1) text.AppendLine();
        }
        try
        {
            var data = new DataPackage();
            data.SetText(text.ToString().TrimEnd('\r', '\n'));
            Clipboard.SetContent(data);
        }
        catch (Exception error) when (error is COMException or UnauthorizedAccessException)
        {
            _status.Text = "无法复制终端内容，请重试。";
        }
    }

    private async Task PasteAsync()
    {
        if (!_ready || _requestClose) return;
        try
        {
            var clipboard = Clipboard.GetContent();
            if (!clipboard.Contains(StandardDataFormats.Text)) return;
            string text = await clipboard.GetTextAsync();
            if (text.Length == 0) return;
            if (_screen.BracketedPaste && text.Length <= MaxPendingInput)
                text = "\x1b[200~" + text.Replace("\x1b", "", StringComparison.Ordinal) + "\x1b[201~";
            QueueInput(text);
        }
        catch (Exception error) when (error is COMException or UnauthorizedAccessException)
        {
            _status.Text = "无法读取剪贴板，请重试。";
        }
        finally
        {
            if (_loaded) _viewport.Focus(FocusState.Programmatic);
        }
    }

    private void QueueInput(string data)
    {
        if (!_loaded || !_ready || _requestClose) return;
        if (data.Length > MaxPendingInput - _input.Length)
        {
            _status.Text = "终端输入队列已满，请缩短文本后重试。";
            return;
        }
        if (_historyOffset != 0) ScrollHistory(-_historyOffset);
        _input.Append(data);
        _ = SendPendingAsync();
    }

    private void RequestClose()
    {
        if (!_openSubmitted || _requestClose) return;
        _requestClose = true;
        _status.Text = "正在关闭远端终端…";
        UpdateButtons();
        _ = SendPendingAsync();
    }

    private async Task SendPendingAsync(bool allowResize = false)
    {
        if (_sending || !_loaded || !_openSubmitted || _closeSubmitted) return;
        _sending = true;
        try
        {
            while (_loaded && _ready && _input.Length > 0)
            {
                string data = _input.ToString();
                _input.Clear();
                if (!await SendInputChunksAsync(data))
                {
                    _input.Clear();
                    break;
                }
            }
            if (!_loaded || !_openSubmitted) return;
            if (_requestClose)
            {
                _closeSubmitted = await SendAsync("close", new { terminal_id = TerminalId });
                if (!_closeSubmitted) _requestClose = false;
                UpdateButtons();
            }
            else if (allowResize && _ready && _sentSize != _desiredSize)
            {
                var (cols, rows) = _desiredSize;
                _sentSize = (cols, rows);
                await SendAsync("resize", new { terminal_id = TerminalId, cols, rows });
            }
        }
        finally
        {
            _sending = false;
            if (_loaded && _openSubmitted && !_closeSubmitted && (_input.Length > 0 || _requestClose))
                _ = SendPendingAsync();
        }
    }

    private async Task<bool> SendInputChunksAsync(string data)
    {
        for (int offset = 0; _loaded && _ready && offset < data.Length;)
        {
            int length = Math.Min(InputChunkSize, data.Length - offset);
            if (offset + length < data.Length && char.IsHighSurrogate(data[offset + length - 1])) length--;
            if (!await SendAsync("input", new { terminal_id = TerminalId, data = data.Substring(offset, length) }))
                return false;
            offset += length;
        }
        return true;
    }

    private async Task<bool> SendAsync(string operation, object parameters)
    {
        try
        {
            await Task.Run(() => _bridge.TerminalCall(_session, operation, parameters));
            return true;
        }
        catch (KfrRdBridgeException error)
        {
            if (_loaded && !_closed) _status.Text = error.Message;
            return false;
        }
    }

    private void UpdateButtons()
    {
        _interrupt.IsEnabled = _paste.IsEnabled = _ready && !_requestClose;
        _close.IsEnabled = _openSubmitted && !_requestClose;
    }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern unsafe bool GetKeyboardState(byte* state);

    [DllImport("user32.dll")]
    private static extern unsafe int ToUnicode(uint key, uint scanCode, byte* state, char* text, int capacity, uint flags);
}
