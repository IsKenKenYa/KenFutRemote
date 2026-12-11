// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Decodes remote RGBA cursor bitmaps into Win32 HCURSOR handles via CreateIconIndirect
// with an LRU cache keyed by cursor_id so remote cursors render as zero-latency hardware cursors.

using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.NativeStream;

internal sealed record RemoteCursorBitmap(long Id, int Width, int Height, int HotX, int HotY, byte[] Rgba);
internal sealed record RemoteCursorState(string Shape = "arrow", RemoteCursorBitmap? Bitmap = null, bool Visible = true);

internal sealed class RemoteHardwareCursorCache : IDisposable
{
    private const int MaxCachedCursors = 64;
    private const int MaxSourceDimension = 256;
    private const int MaxCursorDimension = 128;
    private const uint BI_RGB = 0;
    private const uint DIB_RGB_COLORS = 0;

    [StructLayout(LayoutKind.Sequential)]
    private struct BITMAPINFOHEADER
    {
        public uint biSize;
        public int biWidth;
        public int biHeight;
        public ushort biPlanes;
        public ushort biBitCount;
        public uint biCompression;
        public uint biSizeImage;
        public int biXPelsPerMeter;
        public int biYPelsPerMeter;
        public uint biClrUsed;
        public uint biClrImportant;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BITMAPINFO
    {
        public BITMAPINFOHEADER bmiHeader;
        public uint bmiColors;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct ICONINFO
    {
        [MarshalAs(UnmanagedType.Bool)]
        public bool fIcon;
        public uint xHotspot;
        public uint yHotspot;
        public IntPtr hbmMask;
        public IntPtr hbmColor;
    }

    [DllImport("gdi32.dll", SetLastError = true)]
    private static extern IntPtr CreateDIBSection(
        IntPtr hdc,
        in BITMAPINFO pbmi,
        uint usage,
        out IntPtr ppvBits,
        IntPtr hSection,
        uint offset);

    [DllImport("gdi32.dll", SetLastError = true)]
    private static extern IntPtr CreateBitmap(
        int nWidth,
        int nHeight,
        uint nPlanes,
        uint nBitCount,
        byte[] lpBits);

    [DllImport("gdi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DeleteObject(IntPtr hObject);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr CreateIconIndirect(in ICONINFO piconinfo);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DestroyCursor(IntPtr hCursor);

    [DllImport("user32.dll")]
    private static extern IntPtr LoadCursorW(IntPtr hInstance, IntPtr name);

    private sealed record CachedCursor(RemoteCursorBitmap Bitmap, uint Dpi, IntPtr Handle);
    private readonly Dictionary<long, LinkedListNode<CachedCursor>> _byId = new();
    private readonly LinkedList<CachedCursor> _lru = new();

    internal static IntPtr GetSystemCursor(string shape) => LoadCursorW(IntPtr.Zero, (IntPtr)(shape switch
    {
        "ibeam" => 32513,
        "crosshair" => 32515,
        "resizeLeftRight" => 32644,
        "resizeUpDown" => 32645,
        "openHand" or "closedHand" => 32646,
        "operationNotAllowed" => 32648,
        "pointingHand" or "hand" => 32649,
        _ => 32512,
    }));

    internal RemoteCursorBitmap? FindBitmap(long id) =>
        _byId.TryGetValue(id, out var entry) ? entry.Value.Bitmap : null;

    internal static RemoteCursorBitmap? Decode(long id, int width, int height, int hotX, int hotY, string? colorsBase64)
    {
        if (width is < 1 or > MaxSourceDimension || height is < 1 or > MaxSourceDimension ||
            string.IsNullOrEmpty(colorsBase64)) return null;
        byte[] rgba = new byte[width * height * 4];
        if (colorsBase64.Length != (rgba.Length + 2) / 3 * 4) return null;
        return Convert.TryFromBase64String(colorsBase64, rgba, out int written) && written == rgba.Length
            ? new RemoteCursorBitmap(id, width, height, hotX, hotY, rgba) : null;
    }

    public IntPtr GetOrCreate(RemoteCursorBitmap bitmap, uint dpi)
    {
        dpi = dpi == 0 ? 96 : Math.Clamp(dpi, 48u, 288u);
        if (_byId.TryGetValue(bitmap.Id, out var existing))
        {
            _lru.Remove(existing);
            if (ReferenceEquals(existing.Value.Bitmap, bitmap) && existing.Value.Dpi == dpi)
            {
                _lru.AddFirst(existing);
                return existing.Value.Handle;
            }
            Release(existing.Value.Handle);
        }
        IntPtr handle = CreateHardwareCursor(bitmap, dpi / 96.0);
        _byId[bitmap.Id] = _lru.AddFirst(new CachedCursor(bitmap, dpi, handle));
        if (_lru.Count > MaxCachedCursors && _lru.Last is { } tail)
        {
            _lru.RemoveLast();
            _byId.Remove(tail.Value.Bitmap.Id);
            Release(tail.Value.Handle);
        }
        return handle;
    }

    public void Dispose()
    {
        foreach (var entry in _lru) Release(entry.Handle);
        _lru.Clear();
        _byId.Clear();
    }

    private static void Release(IntPtr handle)
    {
        if (handle != IntPtr.Zero && !DestroyCursor(handle))
            System.Diagnostics.Trace.TraceWarning("无法释放远端光标。");
    }

    private static IntPtr CreateHardwareCursor(RemoteCursorBitmap bitmap, double scale)
    {
        scale = Math.Min(scale, MaxCursorDimension / (double)Math.Max(bitmap.Width, bitmap.Height));
        int width = Math.Max(1, (int)Math.Round(bitmap.Width * scale));
        int height = Math.Max(1, (int)Math.Round(bitmap.Height * scale));
        int hotX = (int)Math.Round(Math.Clamp(bitmap.HotX, 0, bitmap.Width - 1) * width / (double)bitmap.Width);
        int hotY = (int)Math.Round(Math.Clamp(bitmap.HotY, 0, bitmap.Height - 1) * height / (double)bitmap.Height);
        byte[] rgba = bitmap.Rgba;
        var bmi = new BITMAPINFO
        {
            bmiHeader = new BITMAPINFOHEADER
            {
                biSize = (uint)Marshal.SizeOf<BITMAPINFOHEADER>(),
                biWidth = width,
                biHeight = -height, // 负高度表示自顶向下 DIB，与 RGBA 源行序一致。
                biPlanes = 1,
                biBitCount = 32,
                biCompression = BI_RGB,
                biSizeImage = (uint)(width * height * 4),
            },
        };

        IntPtr hbmColor = IntPtr.Zero;
        IntPtr hbmMask = IntPtr.Zero;
        try
        {
            hbmColor = CreateDIBSection(IntPtr.Zero, in bmi, DIB_RGB_COLORS, out IntPtr bits, IntPtr.Zero, 0);
            if (hbmColor == IntPtr.Zero || bits == IntPtr.Zero) return IntPtr.Zero;

            unsafe
            {
                byte* dst = (byte*)bits;
                for (int y = 0; y < height; y++)
                {
                    int sourceRow = ((2 * y + 1) * bitmap.Height / (2 * height)) * bitmap.Width;
                    for (int x = 0; x < width; x++, dst += 4)
                    {
                        int source = (sourceRow + (2 * x + 1) * bitmap.Width / (2 * width)) * 4;
                        int alpha = rgba[source + 3];
                        dst[0] = (byte)((rgba[source + 2] * alpha + 127) / 255);
                        dst[1] = (byte)((rgba[source + 1] * alpha + 127) / 255);
                        dst[2] = (byte)((rgba[source] * alpha + 127) / 255);
                        dst[3] = (byte)alpha;
                    }
                }
            }

            // 1bpp 掩码位图按 WORD（2 字节）对齐，全 0 让 32 位 DIB 的 Alpha 通道决定透明度。
            int maskStride = ((width + 15) / 16) * 2;
            byte[] maskBits = new byte[maskStride * height];
            hbmMask = CreateBitmap(width, height, 1, 1, maskBits);
            if (hbmMask == IntPtr.Zero) return IntPtr.Zero;

            var iconInfo = new ICONINFO
            {
                fIcon = false,
                xHotspot = (uint)Math.Clamp(hotX, 0, width - 1),
                yHotspot = (uint)Math.Clamp(hotY, 0, height - 1),
                hbmMask = hbmMask,
                hbmColor = hbmColor,
            };
            return CreateIconIndirect(in iconInfo);
        }
        finally
        {
            if (hbmColor != IntPtr.Zero) DeleteObject(hbmColor);
            if (hbmMask != IntPtr.Zero) DeleteObject(hbmMask);
        }
    }
}
