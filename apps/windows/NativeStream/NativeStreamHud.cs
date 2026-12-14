// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Lightweight pure-Win32 top-center HUD pill and native popup menu owned by DirectFlipStreamWindow.
// Auto-hides when idle so zero overlay pixels obstruct DXGI DirectFlip / Independent Flip.

using System.Collections.Concurrent;
using System.Diagnostics;
using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Views;

namespace KenFutRemote.WinUI.NativeStream;

internal sealed record NativeHudState(
    string DeviceName,
    string StatusText = "正在连接远端设备…",
    bool IsHealthy = false,
    string RouteLabel = "等待连接",
    string? EngineLabel = null,
    string TelemetryLine = "",
    string? QualityLine = null,
    string? NoticeText = null,
    KfrRdDisplay[]? Displays = null,
    uint ActiveDisplayIndex = 0,
    string ActivePreset = "auto",
    int TargetFps = 60,
    int BitrateMbps = 0,
    string TransportMode = "auto",
    bool IsLocalPreview = false,
    bool MayControl = true,
    bool IsViewOnly = false,
    bool PrivacyActive = false,
    bool Muted = false,
    bool ClipboardSync = true,
    bool RelativeMouseLocked = false,
    bool IsFullscreen = false,
    bool CapturePaused = false,
    KeyboardMapping? KeyboardMapping = null);

internal sealed record NativeHudActions(
    Action<uint> SelectDisplay,
    Action<string> SelectPreset,
    Action<int> SelectBitrate,
    Action<string> SelectTransport,
    Action TogglePrivacy,
    Action ToggleMute,
    Action ToggleClipboard,
    Action ToggleRelativeMouse,
    Action ToggleViewOnly,
    Action ToggleFullscreen,
    Action<StreamKeyChord> SendKeyChord,
    Action<KeyboardMapping> UpdateMapping,
    Action OpenFileTransfer,
    Action OpenTerminal,
    Action Disconnect,
    Action<bool> MenuOpenChanged);

internal sealed class NativeStreamHud : IDisposable
{
    private const string PillClassName = "KenFutRemoteNativeHudPill";
    private const uint WS_POPUP = 0x80000000;
    private const uint WS_EX_TOOLWINDOW = 0x00000080;
    private const uint WS_EX_NOACTIVATE = 0x08000000;
    private const int SW_HIDE = 0;
    private const int SW_SHOWNOACTIVATE = 4;
    private const uint SWP_NOACTIVATE = 0x0010;
    private const uint SWP_NOZORDER = 0x0004;
    private const uint WM_PAINT = 0x000F;
    private const uint WM_ERASEBKGND = 0x0014;
    private const uint WM_MOUSEACTIVATE = 0x0021;
    private const uint WM_TIMER = 0x0113;
    private const uint WM_MOUSEMOVE = 0x0200;
    private const uint WM_LBUTTONUP = 0x0202;
    private const uint WM_RBUTTONUP = 0x0205;
    private const uint WM_MOUSELEAVE = 0x02A3;
    private const int MA_NOACTIVATE = 3;
    private const uint TME_LEAVE = 0x00000002;
    private const uint TimerAutoHide = 1;
    private const uint TimerNotice = 2;
    private const uint AutoHideMs = 2600;
    private const uint NoticeDurationMs = 3500;
    private const uint MF_STRING = 0x0000;
    private const uint MF_SEPARATOR = 0x0800;
    private const uint MF_POPUP = 0x0010;
    private const uint MF_GRAYED = 0x0001;
    private const uint MF_CHECKED = 0x0008;
    private const uint TPM_RETURNCMD = 0x0100;
    private const uint TPM_NONOTIFY = 0x0080;
    private const uint TPM_TOPALIGN = 0x0000;
    private const uint TPM_CENTERALIGN = 0x0004;
    private const int TRANSPARENT = 1;
    private const int PS_SOLID = 0;
    private const uint DT_SINGLELINE = 0x0020;
    private const uint DT_VCENTER = 0x0004;
    private const uint DT_LEFT = 0x0000;
    private const uint DT_END_ELLIPSIS = 0x8000;

    private const uint CmdDisplayBase = 1000;
    private const uint CmdPresetAuto = 2001;
    private const uint CmdPreset60 = 2002;
    private const uint CmdPreset144 = 2003;
    private const uint CmdPreset240 = 2004;
    private const uint CmdBitrateBase = 2100;
    private const uint CmdTransportAuto = 2201;
    private const uint CmdTransportUdp = 2202;
    private const uint CmdTransportUsb = 2203;
    private const uint CmdTransportCompat = 2204;
    private const uint CmdChordSas = 2301;
    private const uint CmdChordWin = 2302;
    private const uint CmdChordAltTab = 2303;
    private const uint CmdChordLock = 2304;
    private const uint CmdMapSmart = 2401;
    private const uint CmdMapPassShortcuts = 2402;
    private const uint CmdTogglePrivacy = 2501;
    private const uint CmdToggleMute = 2502;
    private const uint CmdToggleClipboard = 2503;
    private const uint CmdToggleRelativeMouse = 2504;
    private const uint CmdToggleViewOnly = 2505;
    private const uint CmdToggleFullscreen = 2506;
    private const uint CmdOpenFiles = 2601;
    private const uint CmdOpenTerminal = 2602;
    private const uint CmdDisconnect = 2999;

    private static readonly int[] BitrateChoices = [0, 10, 25, 50, 100, 200, 500];

    private delegate IntPtr WndProcDelegate(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
    private static readonly WndProcDelegate PillProc = DispatchMessage;
    private static readonly ConcurrentDictionary<IntPtr, NativeStreamHud> Instances = new();
    private static readonly object ClassLock = new();
    private static bool _classRegistered;

    private readonly IntPtr _ownerHwnd;
    private readonly NativeHudActions _actions;
    private IntPtr _pillHwnd;
    private NativeHudState _state;
    private string? _transientNotice;
    private bool _visible;
    private bool _suppressed;
    private bool _pointerInside;
    private bool _trackingLeave;
    private bool _menuOpen;
    private bool _disposed;

    public bool IsMenuOpen => _menuOpen;

    public NativeStreamHud(IntPtr ownerHwnd, NativeHudState initialState, NativeHudActions actions)
    {
        _ownerHwnd = ownerHwnd;
        _state = initialState;
        _actions = actions;
        CreatePillWindow();
        UpdateState(initialState, wake: true);
    }

    public void SetSuppressed(bool suppressed)
    {
        _suppressed = suppressed;
        if (suppressed) HidePill();
    }

    public void UpdateState(NativeHudState state, bool wake = false)
    {
        if (_disposed || _pillHwnd == IntPtr.Zero) return;
        bool becameHealthy = !_state.IsHealthy && state.IsHealthy;
        _state = state;
        if (_suppressed) return;
        if (!state.IsHealthy || wake || _visible)
        {
            RepositionAndPaint();
            if (!_visible) ShowPill();
        }
        if (becameHealthy || wake) ArmAutoHide();
    }

    public void ShowNotice(string text)
    {
        if (_disposed || _pillHwnd == IntPtr.Zero) return;
        _transientNotice = text;
        if (_suppressed) return;
        RepositionAndPaint();
        ShowPill();
        KillTimer(_pillHwnd, TimerAutoHide);
        SetTimer(_pillHwnd, TimerNotice, NoticeDurationMs, IntPtr.Zero);
    }

    public void OnOwnerPointerMoved(int clientY, uint dpi)
    {
        if (_disposed || _pillHwnd == IntPtr.Zero || _menuOpen || _suppressed) return;
        int revealZone = Scale(12, dpi);
        if (clientY <= revealZone)
        {
            if (!_visible)
            {
                RepositionAndPaint();
                ShowPill();
            }
            ArmAutoHide();
        }
    }

    public void OnOwnerBoundsChanged()
    {
        if (_disposed || _pillHwnd == IntPtr.Zero || !_visible) return;
        RepositionAndPaint();
    }

    public void OnOwnerDeactivated()
    {
        if (_disposed || _pillHwnd == IntPtr.Zero || _menuOpen) return;
        if (_state.IsHealthy && string.IsNullOrEmpty(_transientNotice)) HidePill();
    }

    public void ShowPopupMenu()
    {
        if (_disposed || _ownerHwnd == IntPtr.Zero || _menuOpen) return;
        _menuOpen = true;
        _actions.MenuOpenChanged(true);
        KillTimer(_pillHwnd, TimerAutoHide);

        uint chosen = 0;
        IntPtr menu = BuildPopupMenu();
        if (menu == IntPtr.Zero)
        {
            _menuOpen = false;
            _actions.MenuOpenChanged(false);
            return;
        }
        try
        {
            GetClientRect(_ownerHwnd, out var client);
            uint dpi = GetDpiForWindow(_ownerHwnd);
            var anchor = new POINT { X = (client.Right - client.Left) / 2, Y = Scale(44, dpi) };
            ClientToScreen(_ownerHwnd, ref anchor);
            SetForegroundWindow(_ownerHwnd);
            chosen = TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_CENTERALIGN | TPM_TOPALIGN,
                anchor.X, anchor.Y, _ownerHwnd, IntPtr.Zero);
        }
        finally
        {
            DestroyMenu(menu);
            _menuOpen = false;
            _actions.MenuOpenChanged(false);
            ArmAutoHide();
        }

        if (chosen != 0) DispatchMenuCommand(chosen);
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        if (_pillHwnd != IntPtr.Zero)
        {
            KillTimer(_pillHwnd, TimerAutoHide);
            KillTimer(_pillHwnd, TimerNotice);
            Instances.TryRemove(_pillHwnd, out _);
            DestroyWindow(_pillHwnd);
            _pillHwnd = IntPtr.Zero;
        }
    }

    private void CreatePillWindow()
    {
        IntPtr hInstance = GetModuleHandleW(null);
        lock (ClassLock)
        {
            if (!_classRegistered)
            {
                var wc = new WNDCLASSEXW
                {
                    cbSize = (uint)Marshal.SizeOf<WNDCLASSEXW>(),
                    lpfnWndProc = Marshal.GetFunctionPointerForDelegate(PillProc),
                    hInstance = hInstance,
                    hCursor = LoadCursorW(IntPtr.Zero, (IntPtr)32649), // IDC_HAND
                    lpszClassName = PillClassName,
                };
                _classRegistered = RegisterClassExW(in wc) != 0;
                if (!_classRegistered)
                    Trace.TraceWarning($"无法注册原生控制条窗口类（Win32 {Marshal.GetLastWin32Error()}）。");
            }
        }
        if (!_classRegistered) return;

        _pillHwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PillClassName,
            "",
            WS_POPUP,
            0, 0, 260, 30,
            _ownerHwnd,
            IntPtr.Zero,
            hInstance,
            IntPtr.Zero);
        if (_pillHwnd != IntPtr.Zero) Instances[_pillHwnd] = this;
    }

    private static IntPtr DispatchMessage(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam) =>
        Instances.TryGetValue(hwnd, out var hud) ? hud.WndProc(hwnd, msg, wParam, lParam) : DefWindowProcW(hwnd, msg, wParam, lParam);

    private IntPtr WndProc(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam)
    {
        switch (msg)
        {
            case WM_MOUSEACTIVATE:
                return (IntPtr)MA_NOACTIVATE;

            case WM_ERASEBKGND:
                return (IntPtr)1;

            case WM_PAINT:
                PaintPill(hwnd);
                return IntPtr.Zero;

            case WM_MOUSEMOVE:
                _pointerInside = true;
                KillTimer(hwnd, TimerAutoHide);
                if (!_trackingLeave)
                {
                    var tme = new TRACKMOUSEEVENT { cbSize = (uint)Marshal.SizeOf<TRACKMOUSEEVENT>(), dwFlags = TME_LEAVE, hwndTrack = hwnd };
                    _trackingLeave = TrackMouseEvent(ref tme);
                }
                return IntPtr.Zero;

            case WM_MOUSELEAVE:
                _pointerInside = false;
                _trackingLeave = false;
                ArmAutoHide();
                return IntPtr.Zero;

            case WM_LBUTTONUP:
            case WM_RBUTTONUP:
                ShowPopupMenu();
                return IntPtr.Zero;

            case WM_TIMER:
                uint timerId = unchecked((uint)wParam.ToInt64());
                if (timerId == TimerNotice)
                {
                    KillTimer(hwnd, TimerNotice);
                    _transientNotice = null;
                    if (_visible) RepositionAndPaint();
                    ArmAutoHide();
                }
                else if (timerId == TimerAutoHide)
                {
                    KillTimer(hwnd, TimerAutoHide);
                    if (_state.IsHealthy && !_pointerInside && !_menuOpen && string.IsNullOrEmpty(_transientNotice))
                        HidePill();
                }
                return IntPtr.Zero;
        }
        return DefWindowProcW(hwnd, msg, wParam, lParam);
    }

    private void ShowPill()
    {
        if (_pillHwnd == IntPtr.Zero) return;
        ShowWindow(_pillHwnd, SW_SHOWNOACTIVATE);
        _visible = true;
    }

    private void HidePill()
    {
        if (_pillHwnd == IntPtr.Zero || !_visible) return;
        ShowWindow(_pillHwnd, SW_HIDE);
        _visible = false;
    }

    private void ArmAutoHide()
    {
        if (_pillHwnd == IntPtr.Zero) return;
        if (_state.IsHealthy && !_pointerInside && !_menuOpen && string.IsNullOrEmpty(_transientNotice))
            SetTimer(_pillHwnd, TimerAutoHide, AutoHideMs, IntPtr.Zero);
        else
            KillTimer(_pillHwnd, TimerAutoHide);
    }

    private string BuildPillText()
    {
        if (!string.IsNullOrEmpty(_transientNotice)) return $"{_transientNotice}  ▾";
        if (!_state.IsHealthy) return $"{_state.DeviceName} · {_state.StatusText}  ▾";
        string core = string.IsNullOrWhiteSpace(_state.TelemetryLine)
            ? $"{_state.DeviceName} · {_state.RouteLabel}"
            : $"{_state.DeviceName} · {_state.TelemetryLine} · {_state.RouteLabel}";
        if (_state.CapturePaused) core += " · 快捷键已暂停";
        else if (_state.RelativeMouseLocked) core += " · 相对鼠标";
        return core + "  ▾";
    }

    private void RepositionAndPaint()
    {
        if (_pillHwnd == IntPtr.Zero || _ownerHwnd == IntPtr.Zero) return;
        if (!GetClientRect(_ownerHwnd, out var client)) return;
        uint dpi = GetDpiForWindow(_ownerHwnd);
        int clientW = Math.Max(200, client.Right - client.Left);
        string text = BuildPillText();
        int height = Scale(30, dpi);
        int measuredW = MeasurePillWidth(text, dpi);
        int width = Math.Clamp(measuredW, Scale(180, dpi), Math.Max(Scale(180, dpi), clientW - Scale(32, dpi)));

        var origin = new POINT { X = (clientW - width) / 2, Y = Scale(10, dpi) };
        ClientToScreen(_ownerHwnd, ref origin);
        SetWindowPos(_pillHwnd, IntPtr.Zero, origin.X, origin.Y, width, height, SWP_NOACTIVATE | SWP_NOZORDER);
        IntPtr rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, height, height);
        if (rgn != IntPtr.Zero && SetWindowRgn(_pillHwnd, rgn, true) == 0)
            DeleteObject(rgn);
        InvalidateRect(_pillHwnd, IntPtr.Zero, false);
    }

    private int MeasurePillWidth(string text, uint dpi)
    {
        IntPtr hdc = GetDC(_pillHwnd);
        if (hdc == IntPtr.Zero) return Scale(320, dpi);
        IntPtr font = CreateHudFont(dpi);
        IntPtr prev = font != IntPtr.Zero ? SelectObject(hdc, font) : IntPtr.Zero;
        try
        {
            if (GetTextExtentPoint32W(hdc, text, text.Length, out var sz))
                return sz.CX + Scale(38, dpi);
            return Scale(320, dpi);
        }
        finally
        {
            if (prev != IntPtr.Zero) SelectObject(hdc, prev);
            if (font != IntPtr.Zero) DeleteObject(font);
            ReleaseDC(_pillHwnd, hdc);
        }
    }

    private void PaintPill(IntPtr hwnd)
    {
        IntPtr hdc = BeginPaint(hwnd, out var ps);
        if (hdc == IntPtr.Zero) return;
        uint dpi = GetDpiForWindow(hwnd);
        GetClientRect(hwnd, out var rect);
        IntPtr bgBrush = CreateSolidBrush(0x00221B18); // BGR #181B22
        IntPtr borderPen = CreatePen(PS_SOLID, 1, 0x004B4038);
        uint dotColor = !string.IsNullOrEmpty(_transientNotice) ? 0x00F6823Bu // blue accent
            : _state.IsHealthy ? 0x005EC522u // green
            : 0x000B9EF5u; // amber
        IntPtr dotBrush = CreateSolidBrush(dotColor);
        IntPtr dotPen = CreatePen(PS_SOLID, 1, dotColor);
        IntPtr font = CreateHudFont(dpi);
        IntPtr oldBrush = IntPtr.Zero, oldPen = IntPtr.Zero, oldFont = IntPtr.Zero;
        try
        {
            int radius = rect.Bottom - rect.Top;
            oldBrush = SelectObject(hdc, bgBrush);
            oldPen = SelectObject(hdc, borderPen);
            RoundRect(hdc, 0, 0, rect.Right - 1, rect.Bottom - 1, radius, radius);

            int dotSize = Scale(7, dpi);
            int dotX = Scale(12, dpi);
            int dotY = (rect.Bottom - dotSize) / 2;
            SelectObject(hdc, dotBrush);
            SelectObject(hdc, dotPen);
            Ellipse(hdc, dotX, dotY, dotX + dotSize, dotY + dotSize);

            oldFont = font != IntPtr.Zero ? SelectObject(hdc, font) : IntPtr.Zero;
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, 0x00F5F3F0);
            var textRect = new RECT
            {
                Left = dotX + dotSize + Scale(8, dpi),
                Top = 0,
                Right = rect.Right - Scale(10, dpi),
                Bottom = rect.Bottom,
            };
            string text = BuildPillText();
            DrawTextW(hdc, text, text.Length, ref textRect, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
        }
        finally
        {
            if (oldFont != IntPtr.Zero) SelectObject(hdc, oldFont);
            if (oldPen != IntPtr.Zero) SelectObject(hdc, oldPen);
            if (oldBrush != IntPtr.Zero) SelectObject(hdc, oldBrush);
            if (font != IntPtr.Zero) DeleteObject(font);
            if (dotPen != IntPtr.Zero) DeleteObject(dotPen);
            if (dotBrush != IntPtr.Zero) DeleteObject(dotBrush);
            if (borderPen != IntPtr.Zero) DeleteObject(borderPen);
            if (bgBrush != IntPtr.Zero) DeleteObject(bgBrush);
            EndPaint(hwnd, in ps);
        }
    }

    private IntPtr BuildPopupMenu()
    {
        IntPtr menu = CreatePopupMenu();
        if (menu == IntPtr.Zero) return IntPtr.Zero;

        string summary = string.IsNullOrWhiteSpace(_state.QualityLine)
            ? $"{_state.DeviceName} · {_state.StatusText}"
            : _state.QualityLine;
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, summary);
        if (!string.IsNullOrWhiteSpace(_state.EngineLabel))
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, $"引擎：{_state.EngineLabel}");
        AppendMenuW(menu, MF_SEPARATOR, 0, null);

        if (!_state.IsLocalPreview)
        {
            if (_state.Displays is { Length: > 0 } displays)
            {
                IntPtr dispMenu = CreatePopupMenu();
                for (int i = 0; i < displays.Length && i < 16; i++)
                {
                    uint flags = MF_STRING | (displays[i].Index == _state.ActiveDisplayIndex ? MF_CHECKED : 0u);
                    AppendMenuW(dispMenu, flags, CmdDisplayBase + displays[i].Index, StreamFormatting.FormatDisplayLabel(displays[i]));
                }
                AppendMenuW(menu, MF_POPUP, (nuint)dispMenu, "切换显示器");
            }

            IntPtr fpsMenu = CreatePopupMenu();
            AppendMenuW(fpsMenu, MF_STRING | (_state.ActivePreset == "auto" ? MF_CHECKED : 0u), CmdPresetAuto, "自动（匹配显示器刷新率）");
            AppendMenuW(fpsMenu, MF_STRING | (_state.ActivePreset == "balanced_60" ? MF_CHECKED : 0u), CmdPreset60, "流畅省流 · 60 FPS");
            AppendMenuW(fpsMenu, MF_STRING | (_state.ActivePreset == "smooth_144" ? MF_CHECKED : 0u), CmdPreset144, "高刷清晰 · 144 FPS");
            AppendMenuW(fpsMenu, MF_STRING | (_state.ActivePreset == "ultra_240" ? MF_CHECKED : 0u), CmdPreset240, "极速原画 · 240 FPS");
            AppendMenuW(menu, MF_POPUP, (nuint)fpsMenu, $"帧率档位（{_state.TargetFps} FPS）");

            IntPtr bitrateMenu = CreatePopupMenu();
            for (int i = 0; i < BitrateChoices.Length; i++)
            {
                int mbps = BitrateChoices[i];
                string label = mbps == 0 ? "自动码率" : $"{mbps} Mbps";
                AppendMenuW(bitrateMenu, MF_STRING | (_state.BitrateMbps == mbps ? MF_CHECKED : 0u), CmdBitrateBase + (uint)i, label);
            }
            AppendMenuW(menu, MF_POPUP, (nuint)bitrateMenu, _state.BitrateMbps == 0 ? "码率上限（自动）" : $"码率上限（{_state.BitrateMbps} Mbps）");

            IntPtr transportMenu = CreatePopupMenu();
            AppendMenuW(transportMenu, MF_STRING | (_state.TransportMode == "auto" ? MF_CHECKED : 0u), CmdTransportAuto, "自动选路");
            AppendMenuW(transportMenu, MF_STRING | (_state.TransportMode == "kfr_udp_fec" ? MF_CHECKED : 0u), CmdTransportUdp, "KFR UDP+FEC");
            AppendMenuW(transportMenu, MF_STRING | (_state.TransportMode == "usb_wired" ? MF_CHECKED : 0u), CmdTransportUsb, "USB 有线直通");
            AppendMenuW(transportMenu, MF_STRING | (_state.TransportMode == "rustdesk_compat" ? MF_CHECKED : 0u), CmdTransportCompat, "RustDesk 兼容");
            AppendMenuW(menu, MF_POPUP, (nuint)transportMenu, "传输协议");

            AppendMenuW(menu, MF_SEPARATOR, 0, null);

            if (_state.MayControl)
            {
                IntPtr chordMenu = CreatePopupMenu();
                AppendMenuW(chordMenu, MF_STRING, CmdChordSas, "Ctrl + Alt + Del (SAS)");
                AppendMenuW(chordMenu, MF_STRING, CmdChordWin, "Win / Command");
                AppendMenuW(chordMenu, MF_STRING, CmdChordAltTab, "Alt + Tab");
                AppendMenuW(chordMenu, MF_STRING, CmdChordLock, "远端锁屏");
                AppendMenuW(menu, MF_POPUP, (nuint)chordMenu, "发送组合键");

                var mapping = _state.KeyboardMapping ?? new KeyboardMapping();
                IntPtr mapMenu = CreatePopupMenu();
                AppendMenuW(mapMenu, MF_STRING | (mapping.SmartMatch ? MF_CHECKED : 0u), CmdMapSmart, "智能匹配目标系统 (Ctrl ⇄ Cmd)");
                AppendMenuW(mapMenu, MF_STRING | (mapping.PassSystemShortcuts ? MF_CHECKED : 0u), CmdMapPassShortcuts, "透传系统快捷键");
                AppendMenuW(menu, MF_POPUP, (nuint)mapMenu, "键盘映射");

                AppendMenuW(menu, MF_STRING | (_state.PrivacyActive ? MF_CHECKED : 0u), CmdTogglePrivacy, "防窥隐私屏");
                AppendMenuW(menu, MF_STRING | (_state.Muted ? MF_CHECKED : 0u), CmdToggleMute, "远端静音");
                AppendMenuW(menu, MF_STRING | (_state.ClipboardSync ? MF_CHECKED : 0u), CmdToggleClipboard, "剪贴板同步");
                AppendMenuW(menu, MF_STRING | (_state.RelativeMouseLocked ? MF_CHECKED : 0u), CmdToggleRelativeMouse, "相对鼠标锁定 (Ctrl+Alt+M)");
            }
            AppendMenuW(menu, MF_STRING | (_state.IsViewOnly ? MF_CHECKED : 0u), CmdToggleViewOnly, "仅观看模式");
            AppendMenuW(menu, MF_SEPARATOR, 0, null);
            AppendMenuW(menu, MF_STRING, CmdOpenFiles, "打开文件传输…");
            AppendMenuW(menu, MF_STRING, CmdOpenTerminal, "打开远程终端…");
            AppendMenuW(menu, MF_SEPARATOR, 0, null);
        }

        AppendMenuW(menu, MF_STRING | (_state.IsFullscreen ? MF_CHECKED : 0u), CmdToggleFullscreen, "全屏显示 (F11)");
        AppendMenuW(menu, MF_STRING, CmdDisconnect, "断开连接");
        return menu;
    }

    private void DispatchMenuCommand(uint cmd)
    {
        if (cmd >= CmdDisplayBase && cmd < CmdDisplayBase + 64)
        {
            _actions.SelectDisplay(cmd - CmdDisplayBase);
            return;
        }
        if (cmd >= CmdBitrateBase && cmd < CmdBitrateBase + (uint)BitrateChoices.Length)
        {
            _actions.SelectBitrate(BitrateChoices[cmd - CmdBitrateBase]);
            return;
        }
        var mapping = _state.KeyboardMapping ?? new KeyboardMapping();
        switch (cmd)
        {
            case CmdPresetAuto: _actions.SelectPreset("auto"); break;
            case CmdPreset60: _actions.SelectPreset("balanced_60"); break;
            case CmdPreset144: _actions.SelectPreset("smooth_144"); break;
            case CmdPreset240: _actions.SelectPreset("ultra_240"); break;
            case CmdTransportAuto: _actions.SelectTransport("auto"); break;
            case CmdTransportUdp: _actions.SelectTransport("kfr_udp_fec"); break;
            case CmdTransportUsb: _actions.SelectTransport("usb_wired"); break;
            case CmdTransportCompat: _actions.SelectTransport("rustdesk_compat"); break;
            case CmdChordSas: _actions.SendKeyChord(StreamKeyChord.Sas); break;
            case CmdChordWin: _actions.SendKeyChord(StreamKeyChord.WinOrCmd); break;
            case CmdChordAltTab: _actions.SendKeyChord(StreamKeyChord.AltTab); break;
            case CmdChordLock: _actions.SendKeyChord(StreamKeyChord.LockScreen); break;
            case CmdMapSmart: _actions.UpdateMapping(mapping with { SmartMatch = !mapping.SmartMatch }); break;
            case CmdMapPassShortcuts: _actions.UpdateMapping(mapping with { PassSystemShortcuts = !mapping.PassSystemShortcuts }); break;
            case CmdTogglePrivacy: _actions.TogglePrivacy(); break;
            case CmdToggleMute: _actions.ToggleMute(); break;
            case CmdToggleClipboard: _actions.ToggleClipboard(); break;
            case CmdToggleRelativeMouse: _actions.ToggleRelativeMouse(); break;
            case CmdToggleViewOnly: _actions.ToggleViewOnly(); break;
            case CmdToggleFullscreen: _actions.ToggleFullscreen(); break;
            case CmdOpenFiles: _actions.OpenFileTransfer(); break;
            case CmdOpenTerminal: _actions.OpenTerminal(); break;
            case CmdDisconnect: _actions.Disconnect(); break;
        }
    }

    private static IntPtr CreateHudFont(uint dpi) =>
        CreateFontW(-Scale(12, dpi), 0, 0, 0, 500, 0, 0, 0, 1, 0, 0, 5, 0, "Segoe UI");

    private static int Scale(int px, uint dpi) =>
        (int)Math.Round(px * ((dpi == 0 ? 96u : dpi) / 96.0));

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct WNDCLASSEXW
    {
        public uint cbSize, style;
        public IntPtr lpfnWndProc;
        public int cbClsExtra, cbWndExtra;
        public IntPtr hInstance, hIcon, hCursor, hbrBackground;
        public string? lpszMenuName;
        public string lpszClassName;
        public IntPtr hIconSm;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RECT { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    private struct POINT { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    private struct SIZE { public int CX, CY; }

    [StructLayout(LayoutKind.Sequential)]
    private unsafe struct PAINTSTRUCT
    {
        public IntPtr hdc;
        public int fErase;
        public RECT rcPaint;
        public int fRestore, fIncUpdate;
        public fixed byte rgbReserved[32];
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct TRACKMOUSEEVENT
    {
        public uint cbSize, dwFlags;
        public IntPtr hwndTrack;
        public uint dwHoverTime;
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern ushort RegisterClassExW(in WNDCLASSEXW wc);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(uint exStyle, string cls, string title, uint style,
        int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr inst, IntPtr param);

    [DllImport("user32.dll")] private static extern IntPtr DefWindowProcW(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr hwnd, int cmd);
    [DllImport("user32.dll")] private static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] private static extern bool GetClientRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] private static extern bool ClientToScreen(IntPtr hwnd, ref POINT pt);
    [DllImport("user32.dll")] private static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern IntPtr LoadCursorW(IntPtr inst, IntPtr name);
    [DllImport("user32.dll")] private static extern bool InvalidateRect(IntPtr hwnd, IntPtr rect, bool erase);
    [DllImport("user32.dll")] private static extern IntPtr BeginPaint(IntPtr hwnd, out PAINTSTRUCT ps);
    [DllImport("user32.dll")] private static extern bool EndPaint(IntPtr hwnd, in PAINTSTRUCT ps);
    [DllImport("user32.dll")] private static extern IntPtr GetDC(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern int ReleaseDC(IntPtr hwnd, IntPtr hdc);
    [DllImport("user32.dll")] private static extern int SetWindowRgn(IntPtr hwnd, IntPtr rgn, bool redraw);
    [DllImport("user32.dll")] private static extern nuint SetTimer(IntPtr hwnd, nuint id, uint elapse, IntPtr proc);
    [DllImport("user32.dll")] private static extern bool KillTimer(IntPtr hwnd, nuint id);
    [DllImport("user32.dll")] private static extern bool TrackMouseEvent(ref TRACKMOUSEEVENT tme);
    [DllImport("user32.dll")] private static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern IntPtr CreatePopupMenu();
    [DllImport("user32.dll")] private static extern bool DestroyMenu(IntPtr menu);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern bool AppendMenuW(IntPtr menu, uint flags, nuint id, string? text);
    [DllImport("user32.dll")] private static extern uint TrackPopupMenuEx(IntPtr menu, uint flags, int x, int y, IntPtr hwnd, IntPtr tpm);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int DrawTextW(IntPtr hdc, string text, int count, ref RECT rect, uint format);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr GetModuleHandleW(string? name);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateSolidBrush(uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr CreatePen(int style, int width, uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr SelectObject(IntPtr hdc, IntPtr obj);
    [DllImport("gdi32.dll")] private static extern bool DeleteObject(IntPtr obj);
    [DllImport("gdi32.dll")] private static extern bool RoundRect(IntPtr hdc, int l, int t, int r, int b, int w, int h);
    [DllImport("gdi32.dll")] private static extern bool Ellipse(IntPtr hdc, int l, int t, int r, int b);
    [DllImport("gdi32.dll")] private static extern int SetBkMode(IntPtr hdc, int mode);
    [DllImport("gdi32.dll")] private static extern uint SetTextColor(IntPtr hdc, uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateRoundRectRgn(int l, int t, int r, int b, int w, int h);
    [DllImport("gdi32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr CreateFontW(int h, int w, int esc, int ori, int weight, uint italic, uint under, uint strike, uint cs, uint outP, uint clipP, uint qual, uint pitch, string face);
    [DllImport("gdi32.dll", CharSet = CharSet.Unicode)] private static extern bool GetTextExtentPoint32W(IntPtr hdc, string text, int count, out SIZE sz);
}
