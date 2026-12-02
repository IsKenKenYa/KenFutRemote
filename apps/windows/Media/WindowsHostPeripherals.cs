// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Shared Win32 clipboard sync (loop-guarded), host cursor shape watcher, and DXGI multi-display descriptor enumeration.

using System.Runtime.InteropServices;
using System.Text.Json;
using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.Media;

public sealed record RemoteDisplayInfo(uint Index, string Name, uint Width, uint Height, ushort RefreshHz, bool IsPrimary)
{
    public string Label => $"{Name} ({Width}×{Height} · {RefreshHz}Hz)";
}

/// <summary>
/// Loop-guarded Win32 Unicode clipboard reader/writer shared by both Host and Client.
/// Uses an explicit owner HWND (required by Win32 `EmptyClipboard` + `SetClipboardData`) and only
/// advances the sequence counter after a successful read so transient clipboard contention never drops updates.
/// </summary>
public sealed class WindowsClipboardSync
{
    private const uint CF_UNICODETEXT = 13;
    private const uint GMEM_MOVEABLE = 0x0002;
    private static readonly IntPtr HWND_MESSAGE = new(-3);

    [DllImport("user32.dll")] private static extern bool OpenClipboard(IntPtr hWndNewOwner);
    [DllImport("user32.dll")] private static extern bool CloseClipboard();
    [DllImport("user32.dll")] private static extern bool EmptyClipboard();
    [DllImport("user32.dll")] private static extern IntPtr GetClipboardData(uint uFormat);
    [DllImport("user32.dll")] private static extern IntPtr SetClipboardData(uint uFormat, IntPtr hMem);
    [DllImport("user32.dll")] private static extern uint GetClipboardSequenceNumber();
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr CreateWindowExW(uint exStyle, string cls, string title, uint style, int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr inst, IntPtr param);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(IntPtr hwnd);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalAlloc(uint uFlags, nuint dwBytes);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalLock(IntPtr hMem);
    [DllImport("kernel32.dll")] private static extern bool GlobalUnlock(IntPtr hMem);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalFree(IntPtr hMem);

    private readonly object _lock = new();
    private string _lastSynced = "";
    private uint _lastSeq;
    private ulong _msgSeq;
    private volatile bool _enabled = true;

    public bool Enabled
    {
        get => _enabled;
        set { _enabled = value; lock (_lock) _lastSeq = GetClipboardSequenceNumber(); }
    }

    public void ResetBaseline()
    {
        lock (_lock)
        {
            _lastSeq = GetClipboardSequenceNumber();
            _lastSynced = TryReadLocalText(out string? txt) ? (txt ?? "") : "";
        }
    }

    public bool TryPollLocalChange(out ulong seq, out string text)
    {
        seq = 0; text = "";
        if (!_enabled) return false;
        uint cur = GetClipboardSequenceNumber();
        lock (_lock)
        {
            if (cur == _lastSeq) return false;
            // Only advance `_lastSeq` AFTER OpenClipboard succeeds so transient locks retry next tick!
            if (!TryReadLocalText(out string? clip)) return false;
            _lastSeq = cur;
            if (string.IsNullOrEmpty(clip) || clip == _lastSynced || clip.Length > 65536) return false;
            _lastSynced = clip;
            _msgSeq++;
            seq = _msgSeq;
            text = clip;
            return true;
        }
    }

    public void ApplyRemoteText(string text, IntPtr ownerHwnd = default)
    {
        if (!_enabled || string.IsNullOrEmpty(text)) return;
        lock (_lock)
        {
            if (text == _lastSynced) return;
            IntPtr tempHwnd = IntPtr.Zero;
            IntPtr hwnd = ownerHwnd;
            if (hwnd == IntPtr.Zero)
            {
                tempHwnd = CreateWindowExW(0, "STATIC", "", 0, 0, 0, 0, 0, HWND_MESSAGE, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
                hwnd = tempHwnd;
            }
            if (hwnd == IntPtr.Zero) return;
            try
            {
                if (!OpenClipboard(hwnd)) return;
                try
                {
                    if (!EmptyClipboard()) return;
                    int bytes = (text.Length + 1) * 2;
                    IntPtr hMem = GlobalAlloc(GMEM_MOVEABLE, (nuint)bytes);
                    if (hMem == IntPtr.Zero) return;
                    IntPtr ptr = GlobalLock(hMem);
                    if (ptr == IntPtr.Zero) { GlobalFree(hMem); return; }
                    try { Marshal.Copy(text.ToCharArray(), 0, ptr, text.Length); Marshal.WriteInt16(ptr, text.Length * 2, 0); }
                    finally { GlobalUnlock(hMem); }
                    if (SetClipboardData(CF_UNICODETEXT, hMem) != IntPtr.Zero)
                    {
                        _lastSynced = text;
                        _lastSeq = GetClipboardSequenceNumber();
                    }
                    else GlobalFree(hMem);
                }
                finally { CloseClipboard(); }
            }
            finally { if (tempHwnd != IntPtr.Zero) DestroyWindow(tempHwnd); }
        }
    }

    private static bool TryReadLocalText(out string? text)
    {
        text = null;
        if (!OpenClipboard(IntPtr.Zero)) return false;
        try
        {
            IntPtr hData = GetClipboardData(CF_UNICODETEXT);
            if (hData == IntPtr.Zero) return true;
            IntPtr ptr = GlobalLock(hData);
            if (ptr == IntPtr.Zero) return true;
            try { text = Marshal.PtrToStringUni(ptr); return true; }
            finally { GlobalUnlock(hData); }
        }
        finally { CloseClipboard(); }
    }
}

/// <summary>
/// Host-side semantic cursor shape detector and DXGI attached display enumerator.
/// </summary>
internal static unsafe class WindowsHostPeripherals
{
    private const uint CURSOR_SHOWING = 0x00000001;

    [StructLayout(LayoutKind.Sequential)]
    private struct CURSORINFO { public uint cbSize, flags; public IntPtr hCursor; public int ptX, ptY; }

    [DllImport("user32.dll")] private static extern bool GetCursorInfo(ref CURSORINFO pci);
    [DllImport("user32.dll")] private static extern IntPtr LoadCursorW(IntPtr hInstance, IntPtr lpCursorName);

    private static readonly IntPtr HArrow = LoadCursorW(IntPtr.Zero, (IntPtr)32512);
    private static readonly IntPtr HIBeam = LoadCursorW(IntPtr.Zero, (IntPtr)32513);
    private static readonly IntPtr HWait = LoadCursorW(IntPtr.Zero, (IntPtr)32514);
    private static readonly IntPtr HCross = LoadCursorW(IntPtr.Zero, (IntPtr)32515);
    private static readonly IntPtr HSizeWE = LoadCursorW(IntPtr.Zero, (IntPtr)32644);
    private static readonly IntPtr HSizeNS = LoadCursorW(IntPtr.Zero, (IntPtr)32645);
    private static readonly IntPtr HNo = LoadCursorW(IntPtr.Zero, (IntPtr)32648);
    private static readonly IntPtr HHand = LoadCursorW(IntPtr.Zero, (IntPtr)32649);

    public static string? DetectCursorShape()
    {
        var ci = new CURSORINFO { cbSize = (uint)Marshal.SizeOf<CURSORINFO>() };
        if (!GetCursorInfo(ref ci)) return null;
        if ((ci.flags & CURSOR_SHOWING) == 0) return "hidden";
        if (ci.hCursor == HIBeam) return "i_beam";
        if (ci.hCursor == HHand) return "pointing_hand";
        if (ci.hCursor == HSizeWE) return "resize_left_right";
        if (ci.hCursor == HSizeNS) return "resize_up_down";
        if (ci.hCursor == HCross) return "crosshair";
        if (ci.hCursor == HWait) return "wait";
        if (ci.hCursor == HNo) return "not_allowed";
        return "arrow";
    }

    public static List<RemoteDisplayInfo> EnumerateAttachedDisplays(ushort fallbackHz)
    {
        var list = new List<RemoteDisplayInfo>();
        if (D3D11VideoSurface.CreateDXGIFactory1(in D3D11VideoSurface.IID_IDXGIFactory2, out IntPtr f2) < 0 || f2 == IntPtr.Zero)
            return list;
        try
        {
            var fVtbl = *(IntPtr**)f2;
            var enumAdapters1 = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)fVtbl[12];
            for (uint ai = 0; ; ai++)
            {
                IntPtr cand = IntPtr.Zero;
                if (enumAdapters1(f2, ai, &cand) < 0 || cand == IntPtr.Zero) break;
                try
                {
                    var aVtbl = *(IntPtr**)cand;
                    D3D11VideoSurface.DXGI_ADAPTER_DESC1 ad = default;
                    ((delegate* unmanaged[Stdcall]<IntPtr, D3D11VideoSurface.DXGI_ADAPTER_DESC1*, int>)aVtbl[10])(cand, &ad);
                    if ((ad.Flags & D3D11VideoSurface.DXGI_ADAPTER_FLAG_SOFTWARE) != 0) continue;

                    var enumOutputs = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)aVtbl[7];
                    IntPtr outPtr = IntPtr.Zero;
                    for (uint oi = 0; enumOutputs(cand, oi, &outPtr) >= 0 && outPtr != IntPtr.Zero; oi++)
                    {
                        try
                        {
                            if (Marshal.QueryInterface(outPtr, in D3D11VideoSurface.IID_IDXGIOutput1, out IntPtr out1) == 0 && out1 != IntPtr.Zero)
                            {
                                try
                                {
                                    D3D11VideoSurface.DXGI_OUTPUT_DESC od = default;
                                    if (((delegate* unmanaged[Stdcall]<IntPtr, D3D11VideoSurface.DXGI_OUTPUT_DESC*, int>)(*(IntPtr**)out1)[7])(out1, &od) >= 0 && od.AttachedToDesktop != 0)
                                    {
                                        uint idx = (uint)list.Count;
                                        uint w = (uint)Math.Max(640, Math.Abs(od.Right - od.Left));
                                        uint h = (uint)Math.Max(360, Math.Abs(od.Bottom - od.Top));
                                        bool primary = od.Left == 0 && od.Top == 0;
                                        list.Add(new RemoteDisplayInfo(idx, primary ? "主显示器" : $"显示器 {idx + 1}", w, h, fallbackHz, primary));
                                    }
                                }
                                finally { Marshal.Release(out1); }
                            }
                        }
                        finally { Marshal.Release(outPtr); outPtr = IntPtr.Zero; }
                    }
                }
                finally { Marshal.Release(cand); }
            }
        }
        finally { Marshal.Release(f2); }
        return list;
    }

    public static string SerializeDisplayList(IReadOnlyList<RemoteDisplayInfo> displays, uint activeIndex) =>
        JsonSerializer.Serialize(new
        {
            type = "display_list",
            active_index = activeIndex,
            displays = displays.Select(d => new
            {
                index = d.Index, name = d.Name, width = d.Width, height = d.Height,
                refresh_hz = d.RefreshHz, is_primary = d.IsPrimary,
            }),
        });
}
