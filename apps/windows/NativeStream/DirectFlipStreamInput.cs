using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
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
    private readonly StreamPressedKeys _keys = new();
    private int _heldButtons;
    private bool _releasingCapture;

    public void SendKey(uint virtualKey, IntPtr lParam, bool down)
    {
        uint flags = unchecked((uint)lParam.ToInt64());
        ushort scancode = Win32KeyboardHook.ResolveSet1Scancode(virtualKey, (flags >> 16) & 0xFF,
            (flags & (1u << 24)) != 0);
        _keys.Send(sink, readMapping(), targetPlatform, scancode, down);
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
        bool mapped = TrySendPosition(hwnd, point);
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
                // SetCapture 返回上一个捕获窗口。用 GetCapture 确认这次捕获成功。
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

    public void ReleaseAll(IntPtr hwnd)
    {
        _keys.Clear();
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
        if (!StreamInputRouter.TryMapPointer(point.X, point.Y, rect.Right - rect.Left, rect.Bottom - rect.Top,
                width, height, _heldButtons != 0, out double x, out double y)) return false;
        sink.SendMouseAbs(x, y);
        return true;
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
}
