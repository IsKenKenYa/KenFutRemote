// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Pure Win32 pointer, keyboard, and IME input router for DirectFlipStreamWindow.

using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Views;

namespace KenFutRemote.WinUI.NativeStream;

internal sealed class DirectFlipStreamInput(
    IStreamInputSink sink,
    Func<(uint Width, uint Height)> readVideoSize,
    Func<KeyboardMapping> readMapping,
    DevicePlatform targetPlatform)
{
    private const uint WmMouseMove = 0x0200;
    private const uint WmLeftButtonDown = 0x0201;
    private const uint WmLeftButtonUp = 0x0202;
    private const uint WmRightButtonDown = 0x0204;
    private const uint WmRightButtonUp = 0x0205;
    private const uint WmMiddleButtonDown = 0x0207;
    private const uint WmMiddleButtonUp = 0x0208;
    private const uint WmMouseWheel = 0x020A;
    private const uint WmXButtonDown = 0x020B;
    private const uint WmXButtonUp = 0x020C;
    private const uint WmMouseHWheel = 0x020E;
    private const uint WmChar = 0x0102;
    private const uint WmImeStartComposition = 0x010D;
    private const uint WmImeEndComposition = 0x010E;
    private const uint WmImeComposition = 0x010F;
    private const uint GcsResultStr = 0x0800;

    private readonly StreamPressedKeys _keys = new();
    private int _heldButtons;
    private bool _releasingCapture;
    private bool _imeComposing;
    private char _highSurrogate;

    public bool RelativeMouseLocked { get; set; }
    public bool IsImeComposing => _imeComposing;

    public void SendScancode(ushort scancode, bool down) =>
        _keys.Send(sink, readMapping(), targetPlatform, scancode, down);

    public void SendKey(uint virtualKey, IntPtr lParam, bool down)
    {
        if (virtualKey == Win32KeyboardHook.VkProcessKey || _imeComposing) return;
        uint flags = unchecked((uint)lParam.ToInt64());
        ushort scancode = Win32KeyboardHook.ResolveSet1Scancode(
            virtualKey, (flags >> 16) & 0xFF, (flags & (1u << 24)) != 0);
        SendScancode(scancode, down);
    }

    public bool HandleImeOrChar(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam, bool hookCapturing)
    {
        switch (message)
        {
            case WmImeStartComposition:
                _imeComposing = true;
                ReleaseKeys();
                return false;

            case WmImeEndComposition:
                _imeComposing = false;
                return false;

            case WmImeComposition:
                if (!hookCapturing && (lParam.ToInt64() & GcsResultStr) != 0)
                {
                    string text = ReadImeResultString(hwnd);
                    if (text.Length > 0) sink.SendText(text);
                }
                return false;

            case WmChar:
                if (hookCapturing || _imeComposing) return false;
                char ch = unchecked((char)wParam.ToInt64());
                if (char.IsHighSurrogate(ch))
                {
                    _highSurrogate = ch;
                    return true;
                }
                char high = _highSurrogate;
                _highSurrogate = '\0';
                if (char.IsControl(ch) || ch < 0x80) return false;
                if (char.IsLowSurrogate(ch))
                {
                    if (high != '\0') sink.SendText(new string([high, ch]));
                }
                else sink.SendText(ch.ToString());
                return true;

            default:
                return false;
        }
    }

    public bool HandleMouse(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam)
    {
        bool wheel = message is WmMouseWheel or WmMouseHWheel;
        int button = message switch
        {
            WmLeftButtonDown or WmLeftButtonUp => 0,
            WmRightButtonDown or WmRightButtonUp => 1,
            WmMiddleButtonDown or WmMiddleButtonUp => 2,
            WmXButtonDown or WmXButtonUp => ((wParam.ToInt64() >> 16) & 0xFFFF) switch
            {
                1 => 3,
                2 => 4,
                _ => -1,
            },
            _ => -1,
        };
        if (!wheel && message != WmMouseMove && button < 0) return false;

        long coordinates = lParam.ToInt64();
        var point = new Point { X = unchecked((short)coordinates), Y = unchecked((short)(coordinates >> 16)) };
        if (wheel && !ScreenToClient(hwnd, ref point)) return true;

        bool mapped = RelativeMouseLocked || TrySendPosition(hwnd, point);
        if (wheel)
        {
            if (mapped)
            {
                int delta = unchecked((short)(wParam.ToInt64() >> 16));
                if (message == WmMouseHWheel) sink.SendMouseWheel(delta, 0);
                else sink.SendMouseWheel(0, delta);
            }
            return true;
        }
        if (button < 0) return true;

        int mask = 1 << button;
        bool down = message is WmLeftButtonDown or WmRightButtonDown or WmMiddleButtonDown or WmXButtonDown;
        if (down && mapped && (_heldButtons & mask) == 0)
        {
            if (_heldButtons == 0)
            {
                SetCapture(hwnd);
                if (GetCapture() != hwnd) return true;
            }
            _heldButtons |= mask;
            sink.SendMouseButton(button, true);
        }
        else if (!down && (_heldButtons & mask) != 0)
        {
            _heldButtons &= ~mask;
            sink.SendMouseButton(button, false);
            if (_heldButtons == 0) ReleaseMouseCapture(hwnd);
        }
        return true;
    }

    public void ReleaseKeys() => _keys.Release(sink);

    public void ReleaseAll(IntPtr hwnd)
    {
        _keys.Clear();
        _imeComposing = false;
        _highSurrogate = '\0';
        for (int button = 0; button < 5; button++)
            if ((_heldButtons & (1 << button)) != 0) sink.SendMouseButton(button, false);
        _heldButtons = 0;
        ReleaseMouseCapture(hwnd);
        sink.SendReleaseAll();
    }

    public static bool IsXButtonMessage(uint message) => message is WmXButtonDown or WmXButtonUp;

    public void OnCaptureChanged(IntPtr hwnd)
    {
        if (!_releasingCapture) ReleaseAll(hwnd);
    }

    private void ReleaseMouseCapture(IntPtr hwnd)
    {
        if (GetCapture() != hwnd) return;
        _releasingCapture = true;
        try
        {
            if (!ReleaseCapture())
                Trace.TraceWarning(new Win32Exception(Marshal.GetLastWin32Error()).Message);
        }
        finally { _releasingCapture = false; }
    }

    private bool TrySendPosition(IntPtr hwnd, Point point)
    {
        if (!GetClientRect(hwnd, out var rect)) return false;
        var (width, height) = readVideoSize();
        if (!StreamPointerGeometry.TryMapPointer(point.X, point.Y, rect.Right - rect.Left, rect.Bottom - rect.Top,
                width, height, _heldButtons != 0, out double x, out double y)) return false;
        if (_heldButtons != 0)
        {
            const double dragMargin = 0.004;
            x = Math.Clamp(x, dragMargin, 1 - dragMargin);
            y = Math.Clamp(y, dragMargin, 1 - dragMargin);
        }
        sink.SendMouseAbs(x, y);
        return true;
    }

    private static string ReadImeResultString(IntPtr hwnd)
    {
        IntPtr himc = ImmGetContext(hwnd);
        if (himc == IntPtr.Zero) return "";
        try
        {
            int bytes = ImmGetCompositionStringW(himc, GcsResultStr, null, 0);
            if (bytes <= 0) return "";
            byte[] buffer = new byte[bytes];
            int read = ImmGetCompositionStringW(himc, GcsResultStr, buffer, (uint)buffer.Length);
            return read > 0 ? Encoding.Unicode.GetString(buffer, 0, read) : "";
        }
        finally { ImmReleaseContext(hwnd, himc); }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Point { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }

    [DllImport("user32.dll")]
    private static extern bool GetClientRect(IntPtr hwnd, out Rect rect);

    [DllImport("user32.dll")]
    private static extern bool ScreenToClient(IntPtr hwnd, ref Point point);

    [DllImport("user32.dll")]
    private static extern IntPtr GetCapture();

    [DllImport("user32.dll")]
    private static extern IntPtr SetCapture(IntPtr hwnd);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool ReleaseCapture();

    [DllImport("imm32.dll")]
    private static extern IntPtr ImmGetContext(IntPtr hwnd);

    [DllImport("imm32.dll")]
    private static extern bool ImmReleaseContext(IntPtr hwnd, IntPtr himc);

    [DllImport("imm32.dll", CharSet = CharSet.Unicode)]
    private static extern int ImmGetCompositionStringW(IntPtr himc, uint index, byte[]? buffer, uint bufferLen);
}
