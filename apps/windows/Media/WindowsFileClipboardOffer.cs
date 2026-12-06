// SPDX-License-Identifier: AGPL-3.0-only
// Ported from CrossDesk `apps/desktop/src/platform/windows/clipboard_file_offer.cpp` (commit cc2ca42)
// Copyright (c) CrossDesk Contributors (GPL-3.0-only; combined under GPLv3 §13 / AGPLv3 §13)
//
// Windows Explorer native file clipboard offer via dedicated STA OLE thread:
// - Exposes `CFSTR_FILEDESCRIPTORW`, `CFSTR_FILECONTENTS` (lazy `IStream`), and `Preferred DropEffect`.
// - Never blocks the WinUI 3 UI thread and never downloads bytes until Explorer actually requests
//   `FileContents` on Ctrl+V paste.

using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
using System.Text;

namespace KenFutRemote.WinUI.Media;

public readonly record struct WindowsClipboardFileEntry(string Name, ulong Size);

public sealed class WindowsFileClipboardOfferController : IDisposable
{
    private const uint WM_QUIT = 0x0012;
    private const uint WM_APP_SET_OFFER = 0x8001;
    private const uint WM_APP_CLEAR_OFFER = 0x8002;
    private const uint GMEM_MOVEABLE = 0x0002;
    private const uint GMEM_ZEROINIT = 0x0040;
    private const uint DROPEFFECT_COPY = 1;
    private const uint FD_ATTRIBUTES = 0x00000004;
    private const uint FD_FILESIZE = 0x00000040;
    private const uint FD_PROGRESSUI = 0x00004000;
    private const uint FD_UNICODE = 0x80000000;
    private const uint FILE_ATTRIBUTE_NORMAL = 0x00000080;
    private const uint STGM_READ = 0x00000000;
    private const uint STGM_SHARE_DENY_WRITE = 0x00000020;
    private const int DV_E_FORMATETC = unchecked((int)0x80040064);
    private const int DV_E_LINDEX = unchecked((int)0x80040068);
    private const int DV_E_DVASPECT = unchecked((int)0x8004006B);
    private const int E_NOTIMPL = unchecked((int)0x80004001);
    private const int E_ABORT = unchecked((int)0x80004004);
    private const int E_OUTOFMEMORY = unchecked((int)0x8007000E);
    private const int OLE_E_ADVISENOTSUPPORTED = unchecked((int)0x80040003);

    private readonly object _lock = new();
    private readonly Thread _staThread;
    private uint _staThreadId;
    private FilePromiseDataObject? _pendingOffer;
    private bool _disposed;

    public WindowsFileClipboardOfferController()
    {
        _staThread = new Thread(RunOleApartmentLoop)
        {
            IsBackground = true,
            Name = "kfr-win-ole-clipboard",
        };
        _staThread.SetApartmentState(ApartmentState.STA);
        _staThread.Start();
    }

    public static string SanitizeWindowsFileName(string raw)
    {
        string baseName = Path.GetFileName(raw ?? string.Empty);
        var sb = new StringBuilder(baseName.Length);
        foreach (char ch in baseName)
        {
            if (ch < 32 || "\\/:*?\"<>|".IndexOf(ch) >= 0) sb.Append('_');
            else sb.Append(ch);
        }
        string cleaned = sb.ToString().TrimEnd('.', ' ');
        return string.IsNullOrEmpty(cleaned) ? "received_file" : cleaned;
    }

    /// 在专用 STA 线程上注册 OLE 延迟文件剪贴板 offer，立即返回不阻塞 WinUI 界面线程。
    public bool Offer(IReadOnlyList<WindowsClipboardFileEntry> entries, Func<Task<IReadOnlyList<string>>> materializeAsync)
    {
        if (_disposed || entries.Count == 0) return false;
        uint tid;
        lock (_lock)
        {
            _pendingOffer = new FilePromiseDataObject(entries, materializeAsync);
            tid = _staThreadId;
        }
        // STA 线程尚未完成消息队列初始化时，待其就绪后会自动消费 _pendingOffer。
        return tid == 0 || PostThreadMessageW(tid, WM_APP_SET_OFFER, IntPtr.Zero, IntPtr.Zero);
    }

    public void Clear()
    {
        if (_disposed) return;
        uint tid;
        lock (_lock)
        {
            _pendingOffer = null;
            tid = _staThreadId;
        }
        if (tid != 0) PostThreadMessageW(tid, WM_APP_CLEAR_OFFER, IntPtr.Zero, IntPtr.Zero);
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        uint tid;
        lock (_lock) tid = _staThreadId;
        if (tid != 0)
        {
            PostThreadMessageW(tid, WM_QUIT, IntPtr.Zero, IntPtr.Zero);
            _staThread.Join(TimeSpan.FromSeconds(1));
        }
    }

    private void RunOleApartmentLoop()
    {
        int hr = OleInitialize(IntPtr.Zero);
        if (hr < 0) return;
        PeekMessageW(out _, IntPtr.Zero, 0, 0, 0);
        FilePromiseDataObject? initialOffer;
        lock (_lock)
        {
            if (_disposed)
            {
                OleUninitialize();
                return;
            }
            _staThreadId = GetCurrentThreadId();
            initialOffer = _pendingOffer;
        }
        if (initialOffer is not null)
        {
            _ = OleSetClipboard(initialOffer);
        }

        try
        {
            while (GetMessageW(out MSG msg, IntPtr.Zero, 0, 0) > 0)
            {
                if (msg.hwnd == IntPtr.Zero)
                {
                    if (msg.message == WM_APP_SET_OFFER)
                    {
                        FilePromiseDataObject? offer;
                        lock (_lock) offer = _pendingOffer;
                        if (offer is not null)
                        {
                            _ = OleSetClipboard(offer);
                        }
                        continue;
                    }
                    if (msg.message == WM_APP_CLEAR_OFFER)
                    {
                        _ = OleSetClipboard(null);
                        continue;
                    }
                }
                TranslateMessage(ref msg);
                DispatchMessageW(ref msg);
            }
        }
        finally
        {
            _ = OleSetClipboard(null);
            OleUninitialize();
        }
    }

    private sealed class FilePromiseDataObject : IDataObject
    {
        private readonly IReadOnlyList<WindowsClipboardFileEntry> _entries;
        private readonly Func<Task<IReadOnlyList<string>>> _materializeAsync;
        private readonly short _cfDescriptor;
        private readonly short _cfContents;
        private readonly short _cfDropEffect;
        private readonly object _cacheLock = new();
        private Task<IReadOnlyList<string>>? _materializedTask;

        public FilePromiseDataObject(
            IReadOnlyList<WindowsClipboardFileEntry> entries,
            Func<Task<IReadOnlyList<string>>> materializeAsync)
        {
            _entries = entries;
            _materializeAsync = materializeAsync;
            _cfDescriptor = unchecked((short)RegisterClipboardFormatW("FileGroupDescriptorW"));
            _cfContents = unchecked((short)RegisterClipboardFormatW("FileContents"));
            _cfDropEffect = unchecked((short)RegisterClipboardFormatW("Preferred DropEffect"));
        }

        public int QueryGetData(ref FORMATETC format)
        {
            if (format.dwAspect != DVASPECT.DVASPECT_CONTENT) return DV_E_DVASPECT;
            if (format.cfFormat == _cfContents)
            {
                bool ok = (format.tymed & TYMED.TYMED_ISTREAM) != 0
                    && format.lindex >= -1
                    && (format.lindex == -1 || format.lindex < _entries.Count);
                return ok ? 0 : DV_E_FORMATETC;
            }
            if ((format.cfFormat == _cfDescriptor || format.cfFormat == _cfDropEffect)
                && (format.tymed & TYMED.TYMED_HGLOBAL) != 0
                && format.lindex == -1)
            {
                return 0;
            }
            return DV_E_FORMATETC;
        }

        public void GetData(ref FORMATETC format, out STGMEDIUM medium)
        {
            medium = default;
            int supported = QueryGetData(ref format);
            if (supported != 0) Marshal.ThrowExceptionForHR(supported);

            if (format.cfFormat == _cfContents)
            {
                if (format.lindex < 0 || format.lindex >= _entries.Count)
                    Marshal.ThrowExceptionForHR(DV_E_LINDEX);

                Task<IReadOnlyList<string>> task;
                lock (_cacheLock)
                {
                    _materializedTask ??= _materializeAsync();
                    task = _materializedTask;
                }
                IReadOnlyList<string> paths = task.GetAwaiter().GetResult();
                if (format.lindex >= paths.Count) Marshal.ThrowExceptionForHR(E_ABORT);

                int streamHr = SHCreateStreamOnFileEx(
                    paths[format.lindex],
                    STGM_READ | STGM_SHARE_DENY_WRITE,
                    FILE_ATTRIBUTE_NORMAL,
                    false,
                    IntPtr.Zero,
                    out IntPtr pStream);
                if (streamHr < 0 || pStream == IntPtr.Zero) Marshal.ThrowExceptionForHR(streamHr < 0 ? streamHr : E_ABORT);

                medium.tymed = TYMED.TYMED_ISTREAM;
                medium.unionmember = pStream;
                medium.pUnkForRelease = null;
                return;
            }

            if (format.cfFormat == _cfDropEffect)
            {
                IntPtr mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, (nuint)sizeof(uint));
                if (mem == IntPtr.Zero) Marshal.ThrowExceptionForHR(E_OUTOFMEMORY);
                IntPtr ptr = GlobalLock(mem);
                if (ptr == IntPtr.Zero) { GlobalFree(mem); Marshal.ThrowExceptionForHR(E_OUTOFMEMORY); }
                Marshal.WriteInt32(ptr, unchecked((int)DROPEFFECT_COPY));
                GlobalUnlock(mem);
                medium.tymed = TYMED.TYMED_HGLOBAL;
                medium.unionmember = mem;
                return;
            }

            int descSize = Marshal.SizeOf<FILEDESCRIPTORW>();
            int totalBytes = sizeof(uint) + _entries.Count * descSize;
            IntPtr hGlobal = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, (nuint)totalBytes);
            if (hGlobal == IntPtr.Zero) Marshal.ThrowExceptionForHR(E_OUTOFMEMORY);
            IntPtr basePtr = GlobalLock(hGlobal);
            if (basePtr == IntPtr.Zero) { GlobalFree(hGlobal); Marshal.ThrowExceptionForHR(E_OUTOFMEMORY); }
            try
            {
                Marshal.WriteInt32(basePtr, _entries.Count);
                for (int i = 0; i < _entries.Count; i++)
                {
                    var desc = new FILEDESCRIPTORW
                    {
                        dwFlags = FD_ATTRIBUTES | FD_FILESIZE | FD_UNICODE | FD_PROGRESSUI,
                        dwFileAttributes = FILE_ATTRIBUTE_NORMAL,
                        nFileSizeHigh = (uint)(_entries[i].Size >> 32),
                        nFileSizeLow = (uint)(_entries[i].Size & 0xFFFF_FFFF),
                        cFileName = SanitizeWindowsFileName(_entries[i].Name),
                    };
                    Marshal.StructureToPtr(desc, IntPtr.Add(basePtr, sizeof(uint) + i * descSize), false);
                }
            }
            finally
            {
                GlobalUnlock(hGlobal);
            }
            medium.tymed = TYMED.TYMED_HGLOBAL;
            medium.unionmember = hGlobal;
        }

        public IEnumFORMATETC EnumFormatEtc(DATADIR direction)
        {
            if (direction != DATADIR.DATADIR_GET) Marshal.ThrowExceptionForHR(E_NOTIMPL);
            FORMATETC[] formats =
            [
                new FORMATETC { cfFormat = _cfDescriptor, dwAspect = DVASPECT.DVASPECT_CONTENT, lindex = -1, tymed = TYMED.TYMED_HGLOBAL },
                new FORMATETC { cfFormat = _cfContents, dwAspect = DVASPECT.DVASPECT_CONTENT, lindex = -1, tymed = TYMED.TYMED_ISTREAM },
                new FORMATETC { cfFormat = _cfDropEffect, dwAspect = DVASPECT.DVASPECT_CONTENT, lindex = -1, tymed = TYMED.TYMED_HGLOBAL },
            ];
            int hr = SHCreateStdEnumFmtEtc((uint)formats.Length, formats, out IEnumFORMATETC enumFmt);
            if (hr < 0) Marshal.ThrowExceptionForHR(hr);
            return enumFmt;
        }

        public void GetDataHere(ref FORMATETC format, ref STGMEDIUM medium) => Marshal.ThrowExceptionForHR(E_NOTIMPL);
        public int GetCanonicalFormatEtc(ref FORMATETC formatIn, out FORMATETC formatOut) { formatOut = default; return E_NOTIMPL; }
        public void SetData(ref FORMATETC formatIn, ref STGMEDIUM medium, bool release) => Marshal.ThrowExceptionForHR(E_NOTIMPL);
        public int DAdvise(ref FORMATETC pFormatetc, ADVF advf, IAdviseSink adviseSink, out int connection) { connection = 0; return OLE_E_ADVISENOTSUPPORTED; }
        public void DUnadvise(int connection) => Marshal.ThrowExceptionForHR(OLE_E_ADVISENOTSUPPORTED);
        public int EnumDAdvise(out IEnumSTATDATA? enumAdvise) { enumAdvise = null; return OLE_E_ADVISENOTSUPPORTED; }
    }

    /// 严格匹配 Win32 `shlobj_core.h` 的 `FILEDESCRIPTORW` 592 字节布局（4 字节对齐，避免 long 字段引入 4 字节填充导致文件名错位）。
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode, Pack = 4)]
    private struct FILEDESCRIPTORW
    {
        public uint dwFlags;
        public Guid clsid;
        public int sizelCx;
        public int sizelCy;
        public int pointlX;
        public int pointlY;
        public uint dwFileAttributes;
        public uint ftCreationTimeLow;
        public uint ftCreationTimeHigh;
        public uint ftLastAccessTimeLow;
        public uint ftLastAccessTimeHigh;
        public uint ftLastWriteTimeLow;
        public uint ftLastWriteTimeHigh;
        public uint nFileSizeHigh;
        public uint nFileSizeLow;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
        public string cFileName;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MSG
    {
        public IntPtr hwnd;
        public uint message;
        public IntPtr wParam;
        public IntPtr lParam;
        public uint time;
        public int ptX;
        public int ptY;
    }

    [DllImport("ole32.dll")] private static extern int OleInitialize(IntPtr pvReserved);
    [DllImport("ole32.dll")] private static extern void OleUninitialize();
    [DllImport("ole32.dll")] private static extern int OleSetClipboard(IDataObject? pDataObj);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern uint RegisterClipboardFormatW(string lpszFormat);
    [DllImport("user32.dll")] private static extern bool PostThreadMessageW(uint idThread, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern int GetMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax);
    [DllImport("user32.dll")] private static extern bool PeekMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax, uint wRemoveMsg);
    [DllImport("user32.dll")] private static extern bool TranslateMessage(ref MSG lpMsg);
    [DllImport("user32.dll")] private static extern IntPtr DispatchMessageW(ref MSG lpMsg);
    [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalAlloc(uint uFlags, nuint dwBytes);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalLock(IntPtr hMem);
    [DllImport("kernel32.dll")] private static extern bool GlobalUnlock(IntPtr hMem);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalFree(IntPtr hMem);
    [DllImport("shlwapi.dll", CharSet = CharSet.Unicode)]
    private static extern int SHCreateStreamOnFileEx(string pszFile, uint grfMode, uint dwAttributes, bool fCreate, IntPtr pstmTemplate, out IntPtr ppstm);
    [DllImport("shell32.dll")]
    private static extern int SHCreateStdEnumFmtEtc(uint cfmt, [In] FORMATETC[] afmt, out IEnumFORMATETC ppenumFormatEtc);
}
