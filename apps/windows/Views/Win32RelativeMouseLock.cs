using System.ComponentModel;
using System.Runtime.InteropServices;
using Windows.Graphics;

namespace KenFutRemote.WinUI.Views;

internal sealed class Win32RelativeMouseLock : IDisposable
{
    internal const uint WmInput = 0x00FF;
    private const uint RidInput = 0x10000003;
    private const uint RidevRemove = 0x00000001;
    private const uint RimTypeMouse = 0;
    private const ushort MouseMoveAbsolute = 0x0001;

    private bool _registered;
    private bool _clipped;
    private int _cursorHideCount;

    public bool IsLocked => _cursorHideCount != 0;
    public bool NeedsRelease => IsLocked || _clipped || _registered;
    public static bool IsForegroundWindow(IntPtr hwnd) => hwnd == GetForegroundWindow();

    public void Lock(IntPtr hwnd, RectInt32 clientRect)
    {
        if (IsLocked) return;
        UpdateClip(hwnd, clientRect);
        try
        {
            RegisterMouse(hwnd, 0);
            _registered = true;
        }
        catch (Win32Exception)
        {
            Unlock();
            throw;
        }

        // ShowCursor 使用计数器，释放时补回本次减少的次数。
        int count;
        do
        {
            count = ShowCursor(false);
            _cursorHideCount++;
        } while (count >= 0);
    }

    public void UpdateClip(IntPtr hwnd, RectInt32 clientRect)
    {
        var topLeft = new Point { X = clientRect.X, Y = clientRect.Y };
        var bottomRight = new Point { X = clientRect.X + clientRect.Width, Y = clientRect.Y + clientRect.Height };
        if (!ClientToScreen(hwnd, ref topLeft) || !ClientToScreen(hwnd, ref bottomRight))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        var rect = new Rect { Left = topLeft.X, Top = topLeft.Y, Right = bottomRight.X, Bottom = bottomRight.Y };
        if (!ClipCursor(ref rect)) throw new Win32Exception(Marshal.GetLastWin32Error());
        _clipped = true;
    }

    public unsafe void Forward(IntPtr input, IStreamInputSink sink)
    {
        if (!IsLocked) return;
        RawMouseInput packet = default;
        uint size = (uint)sizeof(RawMouseInput);
        uint read = GetRawInputData(input, RidInput, &packet, ref size, (uint)sizeof(RawInputHeader));
        if (read == uint.MaxValue) throw new Win32Exception(Marshal.GetLastWin32Error());
        if (read != sizeof(RawMouseInput) || packet.Header.Type != RimTypeMouse ||
            (packet.Flags & MouseMoveAbsolute) != 0) return;
        if (packet.LastX != 0 || packet.LastY != 0) sink.SendMouseRel(packet.LastX, packet.LastY);
    }

    public void Unlock()
    {
        Win32Exception? clipError = null;
        if (_clipped)
        {
            if (ClipCursor(IntPtr.Zero)) _clipped = false;
            else clipError = new Win32Exception(Marshal.GetLastWin32Error());
        }
        while (_cursorHideCount > 0)
        {
            ShowCursor(true);
            _cursorHideCount--;
        }
        if (_registered)
        {
            RegisterMouse(IntPtr.Zero, RidevRemove);
            _registered = false;
        }
        if (clipError is not null) throw clipError;
    }

    public void Dispose() => Unlock();

    private static void RegisterMouse(IntPtr hwnd, uint flags)
    {
        var device = new RawInputDevice { UsagePage = 0x01, Usage = 0x02, Flags = flags, Target = hwnd };
        if (!RegisterRawInputDevices(ref device, 1, (uint)Marshal.SizeOf<RawInputDevice>()))
            throw new Win32Exception(Marshal.GetLastWin32Error());
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputDevice
    {
        public ushort UsagePage, Usage;
        public uint Flags;
        public IntPtr Target;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputHeader
    {
        public uint Type, Size;
        public IntPtr Device, WParam;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RawMouseInput
    {
        public RawInputHeader Header;
        public ushort Flags;
        private readonly ushort _padding;
        private readonly uint _buttons, _rawButtons;
        public int LastX, LastY;
        private readonly uint _extraInformation;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Point { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool RegisterRawInputDevices(ref RawInputDevice devices, uint count, uint size);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern unsafe uint GetRawInputData(IntPtr input, uint command, RawMouseInput* data,
        ref uint size, uint headerSize);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ClientToScreen(IntPtr hwnd, ref Point point);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ClipCursor(ref Rect rect);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ClipCursor(IntPtr rect);

    [DllImport("user32.dll")]
    private static extern int ShowCursor([MarshalAs(UnmanagedType.Bool)] bool show);

    [DllImport("user32.dll")]
    private static extern IntPtr GetForegroundWindow();
}
