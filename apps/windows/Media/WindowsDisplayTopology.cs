using System.ComponentModel;
using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Media;

internal sealed record WindowsDisplay(IntPtr Handle, int Left, int Top, int Right, int Bottom, bool Primary)
{
    public int Width => Right - Left;
    public int Height => Bottom - Top;
}

internal sealed class WindowsDisplayTopology
{
    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo
    {
        public uint Size;
        public Rect Monitor, Work;
        public uint Flags;
    }

    [return: MarshalAs(UnmanagedType.Bool)]
    private delegate bool MonitorCallback(IntPtr monitor, IntPtr dc, ref Rect bounds, IntPtr data);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool EnumDisplayMonitors(IntPtr dc, IntPtr clip, MonitorCallback callback, IntPtr data);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetMonitorInfoW(IntPtr monitor, ref MonitorInfo info);

    private readonly int _left, _top, _width, _height;
    public WindowsDisplay[] Displays { get; }

    private WindowsDisplayTopology(WindowsDisplay[] displays)
    {
        Displays = displays;
        _left = displays.Min(display => display.Left);
        _top = displays.Min(display => display.Top);
        _width = displays.Max(display => display.Right) - _left;
        _height = displays.Max(display => display.Bottom) - _top;
    }

    public static WindowsDisplayTopology Read()
    {
        var displays = new List<WindowsDisplay>();
        int error = 0;
        bool Collect(IntPtr monitor, IntPtr dc, ref Rect bounds, IntPtr data)
        {
            var info = new MonitorInfo { Size = (uint)Marshal.SizeOf<MonitorInfo>() };
            if (!GetMonitorInfoW(monitor, ref info))
            {
                error = Marshal.GetLastWin32Error();
                return false;
            }
            var rect = info.Monitor;
            if (rect.Right > rect.Left && rect.Bottom > rect.Top)
                displays.Add(new WindowsDisplay(monitor, rect.Left, rect.Top, rect.Right, rect.Bottom, (info.Flags & 1) != 0));
            return true;
        }
        if (!EnumDisplayMonitors(IntPtr.Zero, IntPtr.Zero, Collect, IntPtr.Zero))
            throw new Win32Exception(error != 0 ? error : Marshal.GetLastWin32Error());
        if (displays.Count == 0) throw new InvalidOperationException("未检测到可用显示器。");
        return new WindowsDisplayTopology(displays.OrderByDescending(display => display.Primary)
            .ThenBy(display => display.Left).ThenBy(display => display.Top).ToArray());
    }

    public (ushort X, ushort Y) Map(WindowsDisplay display, int x, int y)
    {
        static ushort Scale(int value, int offset, int size, int total) =>
            (ushort)Math.Clamp(Math.Round((offset + Math.Clamp(value, 0, 65535) / 65535.0 * (size - 1) + 0.5)
                * 65535 / total), 0, 65535);
        return (Scale(x, display.Left - _left, display.Width, _width),
                Scale(y, display.Top - _top, display.Height, _height));
    }
}
