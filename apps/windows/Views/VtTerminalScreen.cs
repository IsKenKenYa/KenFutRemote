using System.Globalization;
using System.Text;

namespace KenFutRemote.WinUI.Views;

internal sealed class VtTerminalScreen
{
    internal const int DefaultForeground = 0xE5E5E5;
    internal const int DefaultBackground = 0x101010;
    private const int HistoryCapacity = 2000;
    private const int MaxSequenceLength = 128;
    private const int DecodeChunkSize = 512;
    private const string DecGraphics = "◆▒␉␌␍␊°±␤␋┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·";
    private static readonly int[] Palette =
    [
        0x000000, 0xCD0000, 0x00CD00, 0xCDCD00, 0x5C5CFF, 0xCD00CD, 0x00CDCD, 0xE5E5E5,
        0x7F7F7F, 0xFF0000, 0x00FF00, 0xFFFF00, 0x7070FF, 0xFF00FF, 0x00FFFF, 0xFFFFFF,
    ];

    internal readonly record struct Style(int Foreground, int Background, bool Bold = false,
        bool Inverse = false, bool Underline = false)
    {
        internal static readonly Style Default = new(DefaultForeground, DefaultBackground);
    }

    internal readonly record struct Cell(string? Text, Style Style, byte Width = 1);

    internal sealed class Row(int cols, Style style, bool shared = false)
    {
        internal Cell[] Cells { get; } = CreateCells(cols, style);
        internal int Revision { get; set; }
        internal bool Shared { get; } = shared;
    }

    private sealed class Buffer(int cols, int rows)
    {
        internal Row[] Lines = CreateRows(cols, rows);
        internal int X, Y, Top, Bottom = rows - 1;
        internal bool WrapPending, Origin, UseG1, G0Graphics, G1Graphics;
        internal Style Style = Style.Default;
        internal SavedCursor? Saved;
    }

    private readonly record struct SavedCursor(int X, int Y, Style Style, bool Origin,
        bool WrapPending, bool UseG1, bool G0Graphics, bool G1Graphics);
    private enum ParseState { Text, Escape, Charset, Csi, IgnoreCsi, ControlString, StringEscape }

    private readonly Decoder _decoder = Encoding.UTF8.GetDecoder();
    private readonly Buffer _primary;
    private Buffer? _alternate;
    private readonly Row?[] _history = new Row?[HistoryCapacity];
    private readonly char[] _sequence = new char[MaxSequenceLength];
    private int _sequenceLength, _historyStart, _historyCount;
    private bool _selectG1, _autoWrap = true;
    private ParseState _state;
    private Buffer Active => _alternate ?? _primary;

    internal int Cols { get; private set; }
    internal int Rows { get; private set; }
    internal int CursorColumn => Active.X;
    internal int CursorRow => Active.Y;
    internal bool CursorVisible { get; private set; } = true;
    internal bool ApplicationCursorKeys { get; private set; }
    internal bool BracketedPaste { get; private set; }
    internal int ScrollbackCount => _alternate is null ? _historyCount : 0;

    internal VtTerminalScreen(int cols, int rows)
    {
        Cols = cols;
        Rows = rows;
        _primary = new Buffer(cols, rows);
    }

    internal Row ViewRow(int row, int historyOffset)
    {
        int index = row - historyOffset;
        return index >= 0 ? Active.Lines[index] :
            _history[(_historyStart + _historyCount + index) % HistoryCapacity]!;
    }

    internal void Append(ReadOnlySpan<byte> bytes, bool flush = false)
    {
        Span<char> decoded = stackalloc char[DecodeChunkSize + 2];
        do
        {
            int length = Math.Min(bytes.Length, DecodeChunkSize);
            int chars = _decoder.GetChars(bytes[..length], decoded, flush && length == bytes.Length);
            foreach (var rune in decoded[..chars].EnumerateRunes()) Consume(rune);
            bytes = bytes[length..];
        } while (!bytes.IsEmpty);
    }

    internal void Resize(int cols, int rows)
    {
        if (cols == Cols && rows == Rows) return;
        ResizeBuffer(_primary, cols, rows, saveHistory: true);
        if (_alternate is { } alternate) ResizeBuffer(alternate, cols, rows, saveHistory: false);
        Cols = cols;
        Rows = rows;
    }

    private void ResizeBuffer(Buffer buffer, int cols, int rows, bool saveHistory)
    {
        var resized = CreateRows(cols, rows);
        int offset = Math.Max(0, buffer.Y - rows + 1);
        if (saveHistory)
            for (int i = 0; i < offset; i++) Remember(buffer.Lines[i]);
        int count = Math.Min(buffer.Lines.Length - offset, rows);
        for (int row = 0; row < count; row++)
        {
            resized[row] = new Row(cols, Style.Default);
            var cells = resized[row].Cells;
            Array.Copy(buffer.Lines[row + offset].Cells, cells, Math.Min(cols, Cols));
            if (cells[^1].Width == 2) cells[^1] = new Cell(null, Style.Default);
        }
        buffer.Lines = resized;
        buffer.X = Math.Min(buffer.X, cols - 1);
        buffer.Y -= offset;
        if (buffer.Saved is { } saved)
            buffer.Saved = saved with { Y = Math.Clamp(saved.Y - offset, 0, rows - 1) };
        buffer.Top = 0;
        buffer.Bottom = rows - 1;
        buffer.WrapPending = false;
    }

    private void Consume(Rune rune)
    {
        int code = rune.Value;
        if (_state is ParseState.ControlString or ParseState.StringEscape)
        {
            if (code is 0x07 or 0x18 or 0x1a or 0x9c || (_state == ParseState.StringEscape && code == '\\'))
                _state = ParseState.Text;
            else _state = code == 0x1b ? ParseState.StringEscape : ParseState.ControlString;
            return;
        }
        switch (code)
        {
            case 0x1b: _state = ParseState.Escape; return;
            case 0x9b: StartCsi(); return;
            case 0x90 or 0x98 or 0x9d or 0x9e or 0x9f: _state = ParseState.ControlString; return;
            case 0x18 or 0x1a: _state = ParseState.Text; return;
            case < 0x20 or (>= 0x7f and <= 0x9f):
                Control(code);
                return;
        }

        switch (_state)
        {
            case ParseState.Escape: Escape(code); break;
            case ParseState.Charset:
                if (_selectG1) Active.G1Graphics = code == '0';
                else Active.G0Graphics = code == '0';
                _state = ParseState.Text;
                break;
            case ParseState.Csi:
                if (code is >= 0x40 and <= 0x7e)
                {
                    _state = ParseState.Text;
                    DispatchCsi((char)code);
                }
                else if (_sequenceLength == _sequence.Length || code is < 0x20 or > 0x3f)
                    _state = ParseState.IgnoreCsi;
                else _sequence[_sequenceLength++] = (char)code;
                break;
            case ParseState.IgnoreCsi:
                if (code is >= 0x40 and <= 0x7e) _state = ParseState.Text;
                break;
            default: Print(rune); break;
        }
    }

    private void StartCsi()
    {
        _sequenceLength = 0;
        _state = ParseState.Csi;
    }

    private void Control(int code)
    {
        var buffer = Active;
        switch (code)
        {
            case '\r': Move(0, buffer.Y); break;
            case '\n' or '\v' or '\f' or 0x84: Index(); break;
            case 0x85: Move(0, buffer.Y); Index(); break;
            case 0x8d: ReverseIndex(); break;
            case '\b': Move(buffer.X - 1, buffer.Y); break;
            case '\t': Move((buffer.X / 8 + 1) * 8, buffer.Y); break;
            case 0x0e: buffer.UseG1 = true; break;
            case 0x0f: buffer.UseG1 = false; break;
        }
    }

    private void Escape(int code)
    {
        _state = ParseState.Text;
        switch (code)
        {
            case '[': StartCsi(); break;
            case ']' or 'P' or 'X' or '^' or '_': _state = ParseState.ControlString; break;
            case '(' or ')':
                _selectG1 = code == ')';
                _state = ParseState.Charset;
                break;
            case >= 0x20 and <= 0x2f: _state = ParseState.Charset; break;
            case '7': SaveCursor(); break;
            case '8': RestoreCursor(); break;
            case 'D': Index(); break;
            case 'E': Move(0, Active.Y); Index(); break;
            case 'M': ReverseIndex(); break;
            case 'c':
                _alternate = null;
                _primary.Lines = CreateRows(Cols, Rows);
                _primary.Top = _primary.X = _primary.Y = 0;
                _primary.Bottom = Rows - 1;
                _primary.Saved = null;
                _primary.Origin = _primary.WrapPending = _primary.UseG1 = false;
                _primary.G0Graphics = _primary.G1Graphics = false;
                _primary.Style = Style.Default;
                ApplicationCursorKeys = BracketedPaste = false;
                _autoWrap = CursorVisible = true;
                break;
        }
    }

    private void DispatchCsi(char command)
    {
        var sequence = _sequence.AsSpan(0, _sequenceLength);
        bool privateMode = sequence.Length > 0 && sequence[0] == '?';
        if (privateMode) sequence = sequence[1..];
        Span<int> parameters = stackalloc int[MaxSequenceLength + 1];
        int count = 0;
        int value = 0;
        foreach (char character in sequence)
        {
            if (character == ';') { parameters[count++] = value; value = 0; }
            else if (character is >= '0' and <= '9') value = Math.Min(65535, value * 10 + character - '0');
            else return;
        }
        parameters[count++] = value;
        if (privateMode)
        {
            if (command is 'h' or 'l')
                foreach (int mode in parameters[..count]) SetPrivateMode(mode, command == 'h');
            return;
        }

        var buffer = Active;
        int n = Math.Max(1, parameters[0]);
        int yOrigin = buffer.Origin ? buffer.Top : 0;
        int yLimit = buffer.Origin ? buffer.Bottom : Rows - 1;
        int column = count > 1 ? Math.Max(1, parameters[1]) - 1 : 0;
        switch (command)
        {
            case 'A': Move(buffer.X, Math.Max(buffer.Y - n, buffer.Y >= buffer.Top ? buffer.Top : 0)); break;
            case 'B' or 'e': Move(buffer.X, Math.Min(buffer.Y + n, buffer.Y <= buffer.Bottom ? buffer.Bottom : Rows - 1)); break;
            case 'C' or 'a': Move(buffer.X + n, buffer.Y); break;
            case 'D': Move(buffer.X - n, buffer.Y); break;
            case 'G' or '\x60': Move(n - 1, buffer.Y); break;
            case 'd': Move(buffer.X, Math.Min(yOrigin + n - 1, yLimit)); break;
            case 'H' or 'f': Move(column, Math.Min(yOrigin + n - 1, yLimit)); break;
            case 's': SaveCursor(); break;
            case 'u': RestoreCursor(); break;
            case 'r':
                int bottom = count > 1 && parameters[1] != 0 ? Math.Min(Rows, parameters[1]) - 1 : Rows - 1;
                if (n - 1 < bottom)
                {
                    buffer.Top = n - 1;
                    buffer.Bottom = bottom;
                    Move(0, buffer.Origin ? buffer.Top : 0);
                }
                break;
            case 'J': EraseDisplay(parameters[0]); break;
            case 'K': EraseLine(parameters[0]); break;
            case 'L' when buffer.Y >= buffer.Top && buffer.Y <= buffer.Bottom:
                Scroll(buffer.Y, buffer.Bottom, n, down: true); break;
            case 'M' when buffer.Y >= buffer.Top && buffer.Y <= buffer.Bottom:
                Scroll(buffer.Y, buffer.Bottom, n, down: false); break;
            case 'S': Scroll(buffer.Top, buffer.Bottom, n, down: false, history: true); break;
            case 'T': Scroll(buffer.Top, buffer.Bottom, n, down: true); break;
            case 'P': EditCharacters(n, insert: false); break;
            case '@': EditCharacters(n, insert: true); break;
            case 'X':
                buffer.WrapPending = false;
                Fill(buffer.Y, buffer.X, Math.Min(Cols, buffer.X + n));
                break;
            case 'm': ApplyStyle(parameters[..count]); break;
        }
    }

    private void SetPrivateMode(int mode, bool on)
    {
        switch (mode)
        {
            case 1: ApplicationCursorKeys = on; break;
            case 6: Active.Origin = on; Move(0, on ? Active.Top : 0); break;
            case 7: _autoWrap = on; Active.WrapPending = false; break;
            case 25: CursorVisible = on; break;
            case 47 or 1047 or 1049:
                if (on) _alternate ??= new Buffer(Cols, Rows);
                else _alternate = null;
                break;
            case 1048:
                if (on) SaveCursor();
                else RestoreCursor();
                break;
            case 2004: BracketedPaste = on; break;
        }
    }

    private void ApplyStyle(ReadOnlySpan<int> parameters)
    {
        var style = Active.Style;
        for (int i = 0; i < parameters.Length; i++)
        {
            int code = parameters[i];
            if (code is 38 or 48 && i + 1 < parameters.Length)
            {
                int kind = parameters[++i];
                int length = kind == 5 ? 1 : kind == 2 ? 3 : 0;
                if (length == 0 || i + length >= parameters.Length) break;
                int color = kind == 5 ? IndexedColor(Math.Min(255, parameters[i + 1])) :
                    (Math.Min(255, parameters[i + 1]) << 16) |
                    (Math.Min(255, parameters[i + 2]) << 8) | Math.Min(255, parameters[i + 3]);
                style = code == 38 ? style with { Foreground = color } : style with { Background = color };
                i += length;
                continue;
            }
            style = code switch
            {
                0 => Style.Default,
                1 => style with { Bold = true },
                4 => style with { Underline = true },
                7 => style with { Inverse = true },
                22 => style with { Bold = false },
                24 => style with { Underline = false },
                27 => style with { Inverse = false },
                39 => style with { Foreground = DefaultForeground },
                49 => style with { Background = DefaultBackground },
                >= 30 and <= 37 => style with { Foreground = Palette[code - 30] },
                >= 40 and <= 47 => style with { Background = Palette[code - 40] },
                >= 90 and <= 97 => style with { Foreground = Palette[code - 82] },
                >= 100 and <= 107 => style with { Background = Palette[code - 92] },
                _ => style,
            };
        }
        Active.Style = style;
    }

    private static int IndexedColor(int index)
    {
        if (index < 16) return Palette[index];
        if (index >= 232) return (8 + (index - 232) * 10) * 0x010101;
        int cell = index - 16;
        return (Level(cell / 36) << 16) | (Level(cell / 6 % 6) << 8) | Level(cell % 6);

        static int Level(int n) => n == 0 ? 0 : 55 + 40 * n;
    }

    private void Move(int x, int y)
    {
        var buffer = Active;
        buffer.X = Math.Clamp(x, 0, Cols - 1);
        buffer.Y = Math.Clamp(y, 0, Rows - 1);
        buffer.WrapPending = false;
    }

    private void SaveCursor()
    {
        var b = Active;
        b.Saved = new SavedCursor(b.X, b.Y, b.Style, b.Origin, b.WrapPending, b.UseG1, b.G0Graphics, b.G1Graphics);
    }

    private void RestoreCursor()
    {
        var b = Active;
        if (b.Saved is not { } saved) return;
        Move(saved.X, saved.Y);
        b.Style = saved.Style;
        b.Origin = saved.Origin;
        b.WrapPending = saved.WrapPending && b.X == Cols - 1;
        b.UseG1 = saved.UseG1;
        b.G0Graphics = saved.G0Graphics;
        b.G1Graphics = saved.G1Graphics;
    }

    private void Index()
    {
        var b = Active;
        b.WrapPending = false;
        if (b.Y == b.Bottom) Scroll(b.Top, b.Bottom, 1, down: false, history: true);
        else b.Y = Math.Min(Rows - 1, b.Y + 1);
    }

    private void ReverseIndex()
    {
        var b = Active;
        b.WrapPending = false;
        if (b.Y == b.Top) Scroll(b.Top, b.Bottom, 1, down: true);
        else b.Y = Math.Max(0, b.Y - 1);
    }

    private void Scroll(int top, int bottom, int count, bool down, bool history = false)
    {
        var b = Active;
        b.WrapPending = false;
        count = Math.Min(count, bottom - top + 1);
        int remaining = bottom - top + 1 - count;
        if (history && _alternate is null && top == 0 && bottom == Rows - 1)
            for (int i = 0; i < count; i++) Remember(b.Lines[top + i]);
        Array.Copy(b.Lines, down ? top : top + count, b.Lines, down ? top + count : top, remaining);
        int first = down ? top : bottom - count + 1;
        Array.Fill(b.Lines, new Row(Cols, EraseStyle(), shared: true), first, count);
    }

    private void Remember(Row row)
    {
        _history[(_historyStart + _historyCount) % HistoryCapacity] = row;
        if (_historyCount < HistoryCapacity) _historyCount++;
        else _historyStart = (_historyStart + 1) % HistoryCapacity;
    }

    private void Print(Rune rune)
    {
        var b = Active;
        int width = GlyphWidth(rune);
        if (width == 0)
        {
            var row = b.Lines[b.Y];
            int previous = b.WrapPending ? b.X : b.X - 1;
            if (previous >= 0 && row.Cells[previous].Width == 0) previous--;
            if (previous >= 0 && row.Cells[previous].Text is { Length: < 32 } text)
            {
                row.Cells[previous] = row.Cells[previous] with { Text = text + rune.ToString() };
                row.Revision++;
            }
            return;
        }
        if (width > Cols) width = 1;
        if (_autoWrap && (b.WrapPending || b.X + width > Cols))
        {
            Index();
            b.X = 0;
        }
        if (b.X + width > Cols) width = 1;
        var line = WritableRow(b.Y);
        ClearSplit(line.Cells, b.X, EraseStyle());
        ClearSplit(line.Cells, b.X + width, EraseStyle());
        string glyph = (b.UseG1 ? b.G1Graphics : b.G0Graphics) && rune.Value is >= 0x60 and <= 0x7e
            ? DecGraphics[rune.Value - 0x60].ToString() : rune.ToString();
        line.Cells[b.X] = new Cell(glyph, b.Style, (byte)width);
        if (width == 2) line.Cells[b.X + 1] = new Cell(null, b.Style, 0);
        line.Revision++;
        b.WrapPending = _autoWrap && b.X + width == Cols;
        b.X = Math.Min(Cols - 1, b.X + width);
    }

    private static int GlyphWidth(Rune rune)
    {
        int code = rune.Value;
        if (code < 0x7f) return 1;
        if (Rune.GetUnicodeCategory(rune) is UnicodeCategory.NonSpacingMark or UnicodeCategory.EnclosingMark
            or UnicodeCategory.Format || code is >= 0x1f3fb and <= 0x1f3ff) return 0;
        return code is >= 0x1100 and <= 0x115f or >= 0x2e80 and <= 0xa4cf or >= 0xac00 and <= 0xd7a3
            or >= 0xf900 and <= 0xfaff or >= 0xfe10 and <= 0xfe6f or >= 0xff01 and <= 0xff60
            or >= 0xffe0 and <= 0xffe6 or >= 0x1f300 and <= 0x1faff or >= 0x20000 and <= 0x3fffd ? 2 : 1;
    }

    private Style EraseStyle()
    {
        var style = Active.Style;
        return Style.Default with { Background = style.Inverse ? style.Foreground : style.Background };
    }

    private Row WritableRow(int row)
    {
        var lines = Active.Lines;
        var line = lines[row];
        // 整行清除共享同一空白行，第一次写入时才分配此行。
        if (line.Shared) lines[row] = line = new Row(Cols, line.Cells[0].Style);
        return line;
    }

    private void Fill(int index, int start, int end)
    {
        var style = EraseStyle();
        if (start == 0 && end == Cols)
        {
            Active.Lines[index] = new Row(Cols, style, shared: true);
            return;
        }
        var row = WritableRow(index);
        ClearSplit(row.Cells, start, style);
        ClearSplit(row.Cells, end, style);
        row.Cells.AsSpan(start, end - start).Fill(new Cell(null, style));
        row.Revision++;
    }

    private static void ClearSplit(Cell[] cells, int boundary, Style style)
    {
        if (boundary <= 0 || boundary >= cells.Length || cells[boundary].Width != 0) return;
        cells[boundary - 1] = cells[boundary] = new Cell(null, style);
    }

    private void EraseLine(int mode)
    {
        var b = Active;
        b.WrapPending = false;
        if (mode is >= 0 and <= 2)
            Fill(b.Y, mode == 0 ? b.X : 0, mode == 1 ? b.X + 1 : Cols);
    }

    private void EraseDisplay(int mode)
    {
        var b = Active;
        b.WrapPending = false;
        if (mode == 3)
        {
            if (_alternate is null)
            {
                Array.Clear(_history);
                _historyStart = _historyCount = 0;
            }
            return;
        }
        if (mode is < 0 or > 2) return;
        int first = mode == 0 ? b.Y + 1 : 0;
        int end = mode == 1 ? b.Y : Rows;
        Array.Fill(b.Lines, new Row(Cols, EraseStyle(), shared: true), first, end - first);
        if (mode != 2) Fill(b.Y, mode == 0 ? b.X : 0, mode == 1 ? b.X + 1 : Cols);
    }

    private void EditCharacters(int length, bool insert)
    {
        var b = Active;
        b.WrapPending = false;
        var row = WritableRow(b.Y);
        var cells = row.Cells;
        var style = EraseStyle();
        int start = b.X;
        int count = Math.Min(length, Cols - start);
        ClearSplit(cells, start, style);
        ClearSplit(cells, insert ? Cols - count : start + count, style);
        Array.Copy(cells, insert ? start : start + count, cells, insert ? start + count : start, Cols - start - count);
        cells.AsSpan(insert ? start : Cols - count, count).Fill(new Cell(null, style));
        row.Revision++;
    }

    private static Cell[] CreateCells(int cols, Style style)
    {
        var cells = new Cell[cols];
        Array.Fill(cells, new Cell(null, style));
        return cells;
    }

    private static Row[] CreateRows(int cols, int rows)
    {
        var lines = new Row[rows];
        Array.Fill(lines, new Row(cols, Style.Default, shared: true));
        return lines;
    }
}
