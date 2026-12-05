// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Native Win32 SendInput injector for absolute/relative mouse, buttons, scroll wheel,
// and hardware scancode keyboard events (with cross-platform Ctrl <-> Cmd mapping).

using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Media;

public static class WindowsInputInjector
{
    private const uint INPUT_MOUSE = 0;
    private const uint INPUT_KEYBOARD = 1;

    private const uint MOUSEEVENTF_MOVE = 0x0001;
    private const uint MOUSEEVENTF_LEFTDOWN = 0x0002;
    private const uint MOUSEEVENTF_LEFTUP = 0x0004;
    private const uint MOUSEEVENTF_RIGHTDOWN = 0x0008;
    private const uint MOUSEEVENTF_RIGHTUP = 0x0010;
    private const uint MOUSEEVENTF_MIDDLEDOWN = 0x0020;
    private const uint MOUSEEVENTF_MIDDLEUP = 0x0040;
    private const uint MOUSEEVENTF_XDOWN = 0x0080;
    private const uint MOUSEEVENTF_XUP = 0x0100;
    private const uint MOUSEEVENTF_WHEEL = 0x0800;
    private const uint MOUSEEVENTF_HWHEEL = 0x1000;
    private const uint MOUSEEVENTF_VIRTUALDESK = 0x4000;
    private const uint MOUSEEVENTF_ABSOLUTE = 0x8000;

    private const uint KEYEVENTF_EXTENDEDKEY = 0x0001;
    private const uint KEYEVENTF_KEYUP = 0x0002;
    private const uint KEYEVENTF_UNICODE = 0x0004;
    private const uint KEYEVENTF_SCANCODE = 0x0008;

    private static readonly object StateLock = new();
    private static readonly HashSet<byte> HeldButtons = new();
    private static readonly HashSet<ushort> HeldScancodes = new();

    private const ushort SCANCODE_LCTRL = 0x001D;
    private const ushort SCANCODE_RCTRL = 0xE01D;
    private const ushort SCANCODE_LWIN = 0xE05B;
    private const ushort SCANCODE_RWIN = 0xE05C;

    [StructLayout(LayoutKind.Sequential)]
    private struct INPUT
    {
        public uint type;
        public InputUnion u;
    }

    [StructLayout(LayoutKind.Explicit)]
    private struct InputUnion
    {
        [FieldOffset(0)] public MOUSEINPUT mi;
        [FieldOffset(0)] public KEYBDINPUT ki;
        [FieldOffset(0)] public HARDWAREINPUT hi;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MOUSEINPUT
    {
        public int dx;
        public int dy;
        public uint mouseData;
        public uint dwFlags;
        public uint time;
        public nuint dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct KEYBDINPUT
    {
        public ushort wVk;
        public ushort wScan;
        public uint dwFlags;
        public uint time;
        public nuint dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct HARDWAREINPUT
    {
        public uint uMsg;
        public ushort wParamL;
        public ushort wParamH;
    }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern uint SendInput(uint nInputs, in INPUT pInputs, int cbSize);

    public static bool InjectMouseAbs(ushort xNorm, ushort yNorm)
    {
        var input = new INPUT
        {
            type = INPUT_MOUSE,
            u = new InputUnion
            {
                mi = new MOUSEINPUT
                {
                    dx = xNorm,
                    dy = yNorm,
                    dwFlags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                },
            },
        };
        return SendInput(1, in input, Marshal.SizeOf<INPUT>()) == 1;
    }

    public static bool InjectMouseRel(short dx, short dy)
    {
        var input = new INPUT
        {
            type = INPUT_MOUSE,
            u = new InputUnion
            {
                mi = new MOUSEINPUT
                {
                    dx = dx,
                    dy = dy,
                    dwFlags = MOUSEEVENTF_MOVE,
                },
            },
        };
        return SendInput(1, in input, Marshal.SizeOf<INPUT>()) == 1;
    }

    public static bool InjectMouseButton(byte button, bool pressed)
    {
        (uint flags, uint data) = (button, pressed) switch
        {
            (0, true) => (MOUSEEVENTF_LEFTDOWN, 0u),
            (0, false) => (MOUSEEVENTF_LEFTUP, 0u),
            (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0u),
            (1, false) => (MOUSEEVENTF_RIGHTUP, 0u),
            (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0u),
            (2, false) => (MOUSEEVENTF_MIDDLEUP, 0u),
            (3, true) => (MOUSEEVENTF_XDOWN, 1u),
            (3, false) => (MOUSEEVENTF_XUP, 1u),
            (4, true) => (MOUSEEVENTF_XDOWN, 2u),
            (4, false) => (MOUSEEVENTF_XUP, 2u),
            _ => (0u, 0u),
        };
        if (flags == 0) return false;

        lock (StateLock)
        {
            if (pressed) HeldButtons.Add(button);
            else HeldButtons.Remove(button);
        }

        var input = new INPUT
        {
            type = INPUT_MOUSE,
            u = new InputUnion
            {
                mi = new MOUSEINPUT { mouseData = data, dwFlags = flags },
            },
        };
        return SendInput(1, in input, Marshal.SizeOf<INPUT>()) == 1;
    }

    /// 将跨平台滚轮增量换算为 Windows `WHEEL_DELTA`（120）：
    /// macOS 触控板或细粒度像素值（|raw| < 30）按 4 倍缩放，保证在 Windows 上滚动顺滑；
    /// 已是标准 `WHEEL_DELTA` 级别的值直接透传。
    public static int NormalizeScrollDelta(short raw)
    {
        if (raw == 0) return 0;
        int mag = Math.Abs((int)raw);
        if (mag < 30)
        {
            return Math.Clamp(raw * 4, -1200, 1200);
        }
        return raw;
    }

    public static bool InjectMouseWheel(short dx, short dy)
    {
        bool ok = true;
        int normDy = NormalizeScrollDelta(dy);
        int normDx = NormalizeScrollDelta(dx);
        if (normDy != 0)
        {
            var v = new INPUT
            {
                type = INPUT_MOUSE,
                u = new InputUnion
                {
                    mi = new MOUSEINPUT { mouseData = unchecked((uint)normDy), dwFlags = MOUSEEVENTF_WHEEL },
                },
            };
            ok &= SendInput(1, in v, Marshal.SizeOf<INPUT>()) == 1;
        }
        if (normDx != 0)
        {
            var h = new INPUT
            {
                type = INPUT_MOUSE,
                u = new InputUnion
                {
                    mi = new MOUSEINPUT { mouseData = unchecked((uint)normDx), dwFlags = MOUSEEVENTF_HWHEEL },
                },
            };
            ok &= SendInput(1, in h, Marshal.SizeOf<INPUT>()) == 1;
        }
        return ok;
    }

    public static ushort MapScancode(ushort scancode, bool swapCtrlCmd)
    {
        if (!swapCtrlCmd) return scancode;
        return scancode switch
        {
            SCANCODE_LWIN => SCANCODE_LCTRL,
            SCANCODE_RWIN => SCANCODE_RCTRL,
            SCANCODE_LCTRL => SCANCODE_LWIN,
            SCANCODE_RCTRL => SCANCODE_RWIN,
            _ => scancode,
        };
    }

    public static bool InjectKey(ushort rawScancode, bool pressed, bool swapCtrlCmd = false)
    {
        ushort mapped = MapScancode(rawScancode, swapCtrlCmd);
        lock (StateLock)
        {
            if (pressed) HeldScancodes.Add(mapped);
            else HeldScancodes.Remove(mapped);
        }
        return SendScancodeInput(mapped, pressed);
    }

    private static bool SendScancodeInput(ushort mapped, bool pressed)
    {
        bool extended = (mapped & 0xFF00) == 0xE000;
        ushort scan = (ushort)(mapped & 0x00FF);

        uint flags = KEYEVENTF_SCANCODE;
        if (extended) flags |= KEYEVENTF_EXTENDEDKEY;
        if (!pressed) flags |= KEYEVENTF_KEYUP;

        var input = new INPUT
        {
            type = INPUT_KEYBOARD,
            u = new InputUnion
            {
                ki = new KEYBDINPUT { wScan = scan, dwFlags = flags },
            },
        };
        return SendInput(1, in input, Marshal.SizeOf<INPUT>()) == 1;
    }

    /// 通过 `KEYEVENTF_UNICODE` 注入任意 Unicode 文本（中文 IME / 特殊符号回退通道）。
    public static bool InjectUnicodeText(string text)
    {
        if (string.IsNullOrEmpty(text)) return true;
        bool ok = true;
        foreach (char ch in text)
        {
            var down = new INPUT
            {
                type = INPUT_KEYBOARD,
                u = new InputUnion
                {
                    ki = new KEYBDINPUT { wScan = ch, dwFlags = KEYEVENTF_UNICODE },
                },
            };
            var up = new INPUT
            {
                type = INPUT_KEYBOARD,
                u = new InputUnion
                {
                    ki = new KEYBDINPUT { wScan = ch, dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP },
                },
            };
            ok &= SendInput(1, in down, Marshal.SizeOf<INPUT>()) == 1;
            ok &= SendInput(1, in up, Marshal.SizeOf<INPUT>()) == 1;
        }
        return ok;
    }

    /// 会话断开时释放全部未抬起的远程鼠标键与键盘扫描码，防止被控端残留粘键。
    public static void ReleaseAllInputs()
    {
        byte[] buttons;
        ushort[] keys;
        lock (StateLock)
        {
            buttons = HeldButtons.ToArray();
            keys = HeldScancodes.ToArray();
            HeldButtons.Clear();
            HeldScancodes.Clear();
        }
        foreach (byte btn in buttons)
        {
            InjectMouseButton(btn, pressed: false);
        }
        foreach (ushort sc in keys)
        {
            SendScancodeInput(sc, pressed: false);
        }
    }
}
