// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Lightweight pure-Win32 top-center HUD pill with inline 1-click action buttons and native popup menus.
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
    KeyboardMapping? KeyboardMapping = null,
    bool PacketLossWarning = false,
    string? PacketLossHint = null,
    bool Hdr10Active = false,
    KfrRdSessionCapabilities? Capabilities = null,
    bool StaleFrameWarning = false,
    double RenderedFps = 0,
    double RenderLatencyMs = 0,
    int? RxFps = null,
    int? DecodeFps = null);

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
    Action ToggleHdr,
    Action QuickDowngradeBitrate,
    Action<StreamKeyChord> SendKeyChord,
    Action<KeyboardMapping> UpdateMapping,
    Action OpenFileTransfer,
    Action OpenTerminal,
    Action Retry,
    Action Disconnect,
    Action<bool> MenuOpenChanged);

internal sealed class NativeStreamHud : IDisposable
{
    private enum HudSegmentKind
    {
        Status,
        PacketLoss,
        Display,
        Quality,
        Privacy,
        Fullscreen,
        More,
        Disconnect,
    }

    private readonly record struct HudSegment(
        HudSegmentKind Kind,
        RECT Rect,
        string Label,
        bool Active = false,
        bool Danger = false,
        bool Warning = false,
        bool Disabled = false);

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
    private const uint AutoHideMs = 3000;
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
    private const uint DT_CENTER = 0x0001;
    private const uint DT_END_ELLIPSIS = 0x8000;
    private const uint SRCCOPY = 0x00CC0020;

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
    private const uint CmdToggleHdr = 2507;
    private const uint CmdQuickDowngrade = 2508;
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
    private readonly List<HudSegment> _segments = [];
    private IntPtr _pillHwnd;
    private NativeHudState _state;
    private string? _transientNotice;
    private HudSegmentKind? _hoveredSegment;
    private int _dividerX;
    private bool _visible;
    private bool _suppressed;
    private bool _pointerInside;
    private bool _trackingLeave;
    private bool _menuOpen;
    private bool _disposed;

    public bool IsMenuOpen => _menuOpen;
    private KfrRdSessionCapabilities ActiveCapabilities =>
        _state.Capabilities ?? KfrRdSessionCapabilities.DefaultRustDesk;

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
        bool becameHealthy = (!_state.IsHealthy && state.IsHealthy) ||
            (_state.StaleFrameWarning && !state.StaleFrameWarning);
        bool staleStarted = !_state.StaleFrameWarning && state.StaleFrameWarning;
        _state = state;
        if (_suppressed || IsIconic(_ownerHwnd))
        {
            if (_visible) HidePill();
            return;
        }
        if (!state.IsHealthy || state.StaleFrameWarning || wake || _visible)
        {
            RepositionAndPaint();
            if (!_visible) ShowPill();
        }
        if (becameHealthy || staleStarted || wake) ArmAutoHide();
    }

    public void ShowNotice(string text)
    {
        if (_disposed || _pillHwnd == IntPtr.Zero) return;
        _transientNotice = text;
        if (_suppressed || IsIconic(_ownerHwnd)) return;
        RepositionAndPaint();
        ShowPill();
        KillTimer(_pillHwnd, TimerAutoHide);
        SetTimer(_pillHwnd, TimerNotice, NoticeDurationMs, IntPtr.Zero);
    }

    public void OnOwnerMinimized()
    {
        if (_disposed || _pillHwnd == IntPtr.Zero) return;
        KillTimer(_pillHwnd, TimerAutoHide);
        HidePill();
    }

    public void OnOwnerPointerMoved(int clientY, uint dpi)
    {
        if (_disposed || _pillHwnd == IntPtr.Zero || _menuOpen || _suppressed) return;
        int revealZone = Scale(14, dpi);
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
        if (_state.IsHealthy && !_state.StaleFrameWarning && string.IsNullOrEmpty(_transientNotice)) HidePill();
    }

    public void ShowPopupMenu() => ShowMenuAtAnchor(BuildFullPopupMenu(), anchorRect: null);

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
            0, 0, 420, 34,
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
                    var tme = new TRACKMOUSEEVENT
                    {
                        cbSize = (uint)Marshal.SizeOf<TRACKMOUSEEVENT>(),
                        dwFlags = TME_LEAVE,
                        hwndTrack = hwnd,
                    };
                    _trackingLeave = TrackMouseEvent(ref tme);
                }
                int mx = unchecked((short)(lParam.ToInt64() & 0xFFFF));
                int my = unchecked((short)((lParam.ToInt64() >> 16) & 0xFFFF));
                HudSegment? hit = HitTest(mx, my);
                HudSegmentKind? nextHover = hit is { Disabled: false } seg ? seg.Kind : null;
                if (nextHover != _hoveredSegment)
                {
                    _hoveredSegment = nextHover;
                    InvalidateRect(hwnd, IntPtr.Zero, false);
                }
                return IntPtr.Zero;

            case WM_MOUSELEAVE:
                _pointerInside = false;
                _trackingLeave = false;
                if (_hoveredSegment is not null)
                {
                    _hoveredSegment = null;
                    InvalidateRect(hwnd, IntPtr.Zero, false);
                }
                ArmAutoHide();
                return IntPtr.Zero;

            case WM_LBUTTONUP:
                int cx = unchecked((short)(lParam.ToInt64() & 0xFFFF));
                int cy = unchecked((short)((lParam.ToInt64() >> 16) & 0xFFFF));
                HandleSegmentClick(HitTest(cx, cy));
                return IntPtr.Zero;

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
                    if (_state.IsHealthy && !_state.StaleFrameWarning && !_pointerInside && !_menuOpen && string.IsNullOrEmpty(_transientNotice))
                        HidePill();
                }
                return IntPtr.Zero;
        }
        return DefWindowProcW(hwnd, msg, wParam, lParam);
    }

    private HudSegment? HitTest(int x, int y)
    {
        for (int i = 0; i < _segments.Count; i++)
        {
            var r = _segments[i].Rect;
            if (x >= r.Left && x <= r.Right && y >= r.Top && y <= r.Bottom)
                return _segments[i];
        }
        return null;
    }

    private void HandleSegmentClick(HudSegment? segment)
    {
        if (segment is null)
        {
            ShowPopupMenu();
            return;
        }
        if (segment.Value.Disabled) return;
        switch (segment.Value.Kind)
        {
            case HudSegmentKind.PacketLoss:
                _actions.QuickDowngradeBitrate();
                break;
            case HudSegmentKind.Display:
                if (_state.Displays is { Length: 2 } twoDisplays)
                {
                    uint next = twoDisplays[0].Index == _state.ActiveDisplayIndex
                        ? twoDisplays[1].Index
                        : twoDisplays[0].Index;
                    _actions.SelectDisplay(next);
                }
                else
                {
                    ShowMenuAtAnchor(BuildDisplayPopupMenu(), segment.Value.Rect);
                }
                break;
            case HudSegmentKind.Quality:
                ShowMenuAtAnchor(BuildQualityPopupMenu(), segment.Value.Rect);
                break;
            case HudSegmentKind.Privacy:
                _actions.TogglePrivacy();
                break;
            case HudSegmentKind.Fullscreen:
                _actions.ToggleFullscreen();
                break;
            case HudSegmentKind.More:
                ShowMenuAtAnchor(BuildMorePopupMenu(), segment.Value.Rect);
                break;
            case HudSegmentKind.Disconnect:
                _actions.Disconnect();
                break;
            default:
                ShowPopupMenu();
                break;
        }
    }

    private void ShowMenuAtAnchor(IntPtr menu, RECT? anchorRect)
    {
        if (_disposed || _ownerHwnd == IntPtr.Zero || _menuOpen)
        {
            if (menu != IntPtr.Zero) DestroyMenu(menu);
            return;
        }
        if (menu == IntPtr.Zero) return;

        _menuOpen = true;
        _actions.MenuOpenChanged(true);
        KillTimer(_pillHwnd, TimerAutoHide);

        uint chosen = 0;
        try
        {
            uint dpi = GetDpiForWindow(_ownerHwnd);
            POINT anchor;
            if (anchorRect is { } rect && _pillHwnd != IntPtr.Zero)
            {
                anchor = new POINT { X = (rect.Left + rect.Right) / 2, Y = rect.Bottom + Scale(4, dpi) };
                ClientToScreen(_pillHwnd, ref anchor);
            }
            else
            {
                GetClientRect(_ownerHwnd, out var client);
                anchor = new POINT { X = (client.Right - client.Left) / 2, Y = Scale(48, dpi) };
                ClientToScreen(_ownerHwnd, ref anchor);
            }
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

    private void ShowPill()
    {
        if (_pillHwnd == IntPtr.Zero || IsIconic(_ownerHwnd)) return;
        ShowWindow(_pillHwnd, SW_SHOWNOACTIVATE);
        _visible = true;
    }

    private void HidePill()
    {
        if (_pillHwnd == IntPtr.Zero || !_visible) return;
        ShowWindow(_pillHwnd, SW_HIDE);
        _visible = false;
        _hoveredSegment = null;
    }

    private void ArmAutoHide()
    {
        if (_pillHwnd == IntPtr.Zero) return;
        if (_state.IsHealthy && !_state.StaleFrameWarning && !_pointerInside && !_menuOpen && string.IsNullOrEmpty(_transientNotice))
            SetTimer(_pillHwnd, TimerAutoHide, AutoHideMs, IntPtr.Zero);
        else
            KillTimer(_pillHwnd, TimerAutoHide);
    }

    private string BuildStatusText()
    {
        if (!string.IsNullOrEmpty(_transientNotice)) return _transientNotice;
        if (!_state.IsHealthy) return $"{_state.DeviceName} · {_state.StatusText}";
        if (_state.StaleFrameWarning)
            return $"{_state.DeviceName} · 等待远端响应… · {_state.RouteLabel}";
        string core = string.IsNullOrWhiteSpace(_state.TelemetryLine)
            ? $"{_state.DeviceName} · {_state.RouteLabel}"
            : $"{_state.DeviceName} · {_state.TelemetryLine} · {_state.RouteLabel}";
        if (_state.CapturePaused) core += " · 快捷键暂停";
        else if (_state.RelativeMouseLocked) core += " · 相对鼠标";
        return core;
    }

    private List<(HudSegmentKind Kind, string Label, bool Active, bool Danger, bool Warning, bool Disabled)> BuildActionSpecs()
    {
        var caps = ActiveCapabilities;
        var specs = new List<(HudSegmentKind, string, bool, bool, bool, bool)>(7);
        if (!_state.IsLocalPreview)
        {
            if (_state.PacketLossWarning && _state.IsHealthy && caps.LiveBitrateSwitch)
                specs.Add((HudSegmentKind.PacketLoss, _state.PacketLossHint ?? "丢帧·降码率", false, false, true, false));

            if (_state.Displays is { Length: > 0 })
            {
                string dispLabel = _state.Displays.Length > 1 ? $"屏{_state.ActiveDisplayIndex + 1}" : "屏";
                specs.Add((HudSegmentKind.Display, dispLabel, false, false, false, !caps.LiveDisplaySwitch));
            }
            specs.Add((HudSegmentKind.Quality, _state.Hdr10Active ? "画质·HDR" : "画质", _state.Hdr10Active, false, false, false));
            if (_state.MayControl)
                specs.Add((HudSegmentKind.Privacy, "隐私", _state.PrivacyActive && caps.LivePrivacyMode, false, false, !caps.LivePrivacyMode));
        }

        specs.Add((HudSegmentKind.Fullscreen, _state.IsFullscreen ? "退全屏" : "全屏", _state.IsFullscreen, false, false, false));
        if (!_state.IsLocalPreview)
            specs.Add((HudSegmentKind.More, "更多▾", false, false, false, false));
        specs.Add((HudSegmentKind.Disconnect, "断开", false, true, false, false));
        return specs;
    }

    private void RepositionAndPaint()
    {
        if (_pillHwnd == IntPtr.Zero || _ownerHwnd == IntPtr.Zero) return;
        if (!GetClientRect(_ownerHwnd, out var client)) return;
        uint dpi = GetDpiForWindow(_ownerHwnd);
        int clientW = Math.Max(260, client.Right - client.Left);
        int height = Scale(34, dpi);
        int maxPillW = Math.Max(Scale(240, dpi), clientW - Scale(24, dpi));
        int desiredW = ComputeLayout(maxPillW, height, dpi);
        int width = Math.Clamp(desiredW, Math.Min(Scale(240, dpi), maxPillW), maxPillW);
        if (width != desiredW) ComputeLayout(width, height, dpi);

        var origin = new POINT { X = (clientW - width) / 2, Y = Scale(10, dpi) };
        ClientToScreen(_ownerHwnd, ref origin);
        SetWindowPos(_pillHwnd, IntPtr.Zero, origin.X, origin.Y, width, height, SWP_NOACTIVATE | SWP_NOZORDER);
        IntPtr rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, height, height);
        if (rgn != IntPtr.Zero && SetWindowRgn(_pillHwnd, rgn, true) == 0)
            DeleteObject(rgn);
        InvalidateRect(_pillHwnd, IntPtr.Zero, false);
    }

    private int ComputeLayout(int availableWidth, int height, uint dpi)
    {
        _segments.Clear();
        string statusText = BuildStatusText();
        var specs = BuildActionSpecs();

        int btnPadX = Scale(9, dpi);
        int btnGap = Scale(4, dpi);
        int outerPadRight = Scale(6, dpi);
        int dividerGap = Scale(8, dpi);
        int leftPrefix = Scale(26, dpi); // left margin + status dot + gap
        int btnTop = Scale(4, dpi);
        int btnBottom = height - Scale(4, dpi);

        IntPtr hdc = GetDC(_pillHwnd);
        IntPtr font = CreateHudFont(dpi);
        IntPtr prevFont = hdc != IntPtr.Zero && font != IntPtr.Zero ? SelectObject(hdc, font) : IntPtr.Zero;
        try
        {
            int statusTextW = MeasureText(hdc, statusText, dpi);
            int[] btnWidths = new int[specs.Count];
            int totalButtonsW = 0;
            for (int i = 0; i < specs.Count; i++)
            {
                btnWidths[i] = MeasureText(hdc, specs[i].Label, dpi) + btnPadX * 2;
                totalButtonsW += btnWidths[i];
                if (i > 0) totalButtonsW += btnGap;
            }

            int idealWidth = leftPrefix + statusTextW + dividerGap * 2 + totalButtonsW + outerPadRight;
            int finalW = Math.Min(idealWidth, availableWidth);

            int rightCursor = finalW - outerPadRight;
            for (int i = specs.Count - 1; i >= 0; i--)
            {
                int left = rightCursor - btnWidths[i];
                _segments.Add(new HudSegment(
                    specs[i].Kind,
                    new RECT { Left = left, Top = btnTop, Right = rightCursor, Bottom = btnBottom },
                    specs[i].Label,
                    specs[i].Active,
                    specs[i].Danger,
                    specs[i].Warning,
                    specs[i].Disabled));
                rightCursor = left - btnGap;
            }

            _dividerX = rightCursor + btnGap - dividerGap;
            int statusRight = Math.Max(leftPrefix, _dividerX - dividerGap);
            _segments.Add(new HudSegment(
                HudSegmentKind.Status,
                new RECT { Left = leftPrefix, Top = 0, Right = statusRight, Bottom = height },
                statusText));
            return idealWidth;
        }
        finally
        {
            if (prevFont != IntPtr.Zero) SelectObject(hdc, prevFont);
            if (font != IntPtr.Zero) DeleteObject(font);
            if (hdc != IntPtr.Zero) ReleaseDC(_pillHwnd, hdc);
        }
    }

    private static int MeasureText(IntPtr hdc, string text, uint dpi)
    {
        if (hdc != IntPtr.Zero && text.Length > 0 && GetTextExtentPoint32W(hdc, text, text.Length, out var sz))
            return sz.CX;
        return Scale(Math.Max(24, text.Length * 9), dpi);
    }

    private void PaintPill(IntPtr hwnd)
    {
        IntPtr hdc = BeginPaint(hwnd, out var ps);
        if (hdc == IntPtr.Zero) return;
        uint dpi = GetDpiForWindow(hwnd);
        GetClientRect(hwnd, out var rect);
        int w = Math.Max(1, rect.Right - rect.Left);
        int h = Math.Max(1, rect.Bottom - rect.Top);

        IntPtr memDc = CreateCompatibleDC(hdc);
        IntPtr memBmp = memDc != IntPtr.Zero ? CreateCompatibleBitmap(hdc, w, h) : IntPtr.Zero;
        IntPtr prevBmp = memBmp != IntPtr.Zero ? SelectObject(memDc, memBmp) : IntPtr.Zero;
        IntPtr targetDc = memBmp != IntPtr.Zero ? memDc : hdc;

        IntPtr bgBrush = CreateSolidBrush(0x00221B18); // BGR #181B22
        IntPtr borderPen = CreatePen(PS_SOLID, 1, 0x004B4038);
        IntPtr divPen = CreatePen(PS_SOLID, 1, 0x00453A33);
        uint dotColor = !string.IsNullOrEmpty(_transientNotice) ? 0x00F6823Bu
            : (_state.StaleFrameWarning || _state.PacketLossWarning) ? 0x000B9EF5u
            : _state.IsHealthy ? 0x005EC522u
            : 0x000B9EF5u;
        IntPtr dotBrush = CreateSolidBrush(dotColor);
        IntPtr dotPen = CreatePen(PS_SOLID, 1, dotColor);
        IntPtr font = CreateHudFont(dpi);
        IntPtr oldBrush = IntPtr.Zero, oldPen = IntPtr.Zero, oldFont = IntPtr.Zero;
        try
        {
            oldBrush = SelectObject(targetDc, bgBrush);
            oldPen = SelectObject(targetDc, borderPen);
            RoundRect(targetDc, 0, 0, w - 1, h - 1, h, h);

            int dotSize = Scale(7, dpi);
            int dotX = Scale(12, dpi);
            int dotY = (h - dotSize) / 2;
            SelectObject(targetDc, dotBrush);
            SelectObject(targetDc, dotPen);
            Ellipse(targetDc, dotX, dotY, dotX + dotSize, dotY + dotSize);

            if (_dividerX > dotX + dotSize + Scale(16, dpi))
            {
                SelectObject(targetDc, divPen);
                int padY = Scale(8, dpi);
                MoveToEx(targetDc, _dividerX, padY, IntPtr.Zero);
                LineTo(targetDc, _dividerX, h - padY);
            }

            oldFont = font != IntPtr.Zero ? SelectObject(targetDc, font) : IntPtr.Zero;
            SetBkMode(targetDc, TRANSPARENT);
            int btnRadius = Scale(12, dpi);

            for (int i = 0; i < _segments.Count; i++)
            {
                var seg = _segments[i];
                bool hovered = _hoveredSegment == seg.Kind;
                if (seg.Kind == HudSegmentKind.Status)
                {
                    if (seg.Rect.Right > seg.Rect.Left + Scale(8, dpi))
                    {
                        SetTextColor(targetDc, hovered ? 0x00FFFFFFu : 0x00F5F3F0u);
                        RECT tr = seg.Rect;
                        DrawTextW(targetDc, seg.Label, seg.Label.Length, ref tr,
                            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    }
                    continue;
                }

                uint fill = seg.Disabled
                    ? 0x00221C18u
                    : seg.Danger
                        ? (hovered ? 0x002626DCu : 0x001C1CB9u)
                        : seg.Warning
                            ? (hovered ? 0x00145A8Au : 0x0010456Bu)
                            : seg.Active
                                ? (hovered ? 0x00A8582Fu : 0x008A4725u)
                                : (hovered ? 0x003D312Au : 0x002A221Eu);
                uint stroke = seg.Disabled
                    ? 0x00302824u
                    : seg.Danger
                        ? 0x003030EFu
                        : seg.Warning
                            ? 0x002482C4u
                            : seg.Active
                                ? 0x00D87A3Bu
                                : (hovered ? 0x00584B42u : 0x00362D27u);
                uint textColor = seg.Disabled
                    ? 0x0078706Au
                    : seg.Warning
                        ? 0x008AE6FDu
                        : (seg.Danger || seg.Active || hovered) ? 0x00FFFFFFu
                        : 0x00E4E0DCu;

                IntPtr bBrush = CreateSolidBrush(fill);
                IntPtr bPen = CreatePen(PS_SOLID, 1, stroke);
                try
                {
                    SelectObject(targetDc, bBrush);
                    SelectObject(targetDc, bPen);
                    RoundRect(targetDc, seg.Rect.Left, seg.Rect.Top, seg.Rect.Right, seg.Rect.Bottom, btnRadius, btnRadius);
                }
                finally
                {
                    SelectObject(targetDc, bgBrush);
                    SelectObject(targetDc, borderPen);
                    if (bPen != IntPtr.Zero) DeleteObject(bPen);
                    if (bBrush != IntPtr.Zero) DeleteObject(bBrush);
                }

                SetTextColor(targetDc, textColor);
                RECT br = seg.Rect;
                DrawTextW(targetDc, seg.Label, seg.Label.Length, ref br, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }

            if (targetDc != hdc)
                BitBlt(hdc, 0, 0, w, h, targetDc, 0, 0, SRCCOPY);
        }
        finally
        {
            if (oldFont != IntPtr.Zero) SelectObject(targetDc, oldFont);
            if (oldPen != IntPtr.Zero) SelectObject(targetDc, oldPen);
            if (oldBrush != IntPtr.Zero) SelectObject(targetDc, oldBrush);
            if (font != IntPtr.Zero) DeleteObject(font);
            if (dotPen != IntPtr.Zero) DeleteObject(dotPen);
            if (dotBrush != IntPtr.Zero) DeleteObject(dotBrush);
            if (divPen != IntPtr.Zero) DeleteObject(divPen);
            if (borderPen != IntPtr.Zero) DeleteObject(borderPen);
            if (bgBrush != IntPtr.Zero) DeleteObject(bgBrush);
            if (prevBmp != IntPtr.Zero) SelectObject(memDc, prevBmp);
            if (memBmp != IntPtr.Zero) DeleteObject(memBmp);
            if (memDc != IntPtr.Zero) DeleteDC(memDc);
            EndPaint(hwnd, in ps);
        }
    }

    private string? BuildFrameTelemetryMenuLine()
    {
        if (_state.IsLocalPreview) return null;
        if (_state.RxFps is null && _state.DecodeFps is not > 0 && _state.RenderedFps <= 0) return null;
        string rxText = _state.RxFps is { } rx ? $"{rx}" : "—";
        string renderText = _state.RenderedFps > 0 ? $"{_state.RenderedFps:F0}" : "0";
        string latency = _state.RenderLatencyMs > 0 ? $" · 渲染耗时 {_state.RenderLatencyMs:F1} ms" : "";
        if (_state.DecodeFps is int decode && decode > 0)
            return $"收帧 {rxText} / 解码 {decode} / 渲染 {renderText} FPS{latency}";
        return $"收帧 {rxText} / 渲染 {renderText} FPS{latency}";
    }

    private IntPtr BuildDisplayPopupMenu()
    {
        IntPtr menu = CreatePopupMenu();
        if (menu == IntPtr.Zero) return IntPtr.Zero;
        var caps = ActiveCapabilities;
        if (!caps.LiveDisplaySwitch)
        {
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, "当前串流模式不支持实时切屏");
            return menu;
        }
        if (_state.Displays is { Length: > 0 } displays)
        {
            for (int i = 0; i < displays.Length && i < 16; i++)
            {
                uint flags = MF_STRING | (displays[i].Index == _state.ActiveDisplayIndex ? MF_CHECKED : 0u);
                AppendMenuW(menu, flags, CmdDisplayBase + displays[i].Index, StreamFormatting.FormatDisplayLabel(displays[i]));
            }
        }
        else
        {
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, "等待远端显示器信息");
        }
        return menu;
    }

    private IntPtr BuildQualityPopupMenu()
    {
        IntPtr menu = CreatePopupMenu();
        if (menu == IntPtr.Zero) return IntPtr.Zero;
        var caps = ActiveCapabilities;
        string fpsSuffix = caps.LiveFpsSwitch ? "" : "（重连生效）";
        string bitrateSuffix = (!caps.LiveFpsSwitch || !caps.LiveBitrateSwitch) ? "（重连生效）" : "";
        bool hasHeader = false;
        if (!string.IsNullOrWhiteSpace(_state.QualityLine))
        {
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, _state.QualityLine);
            hasHeader = true;
        }
        if (BuildFrameTelemetryMenuLine() is { } frameTelemetry)
        {
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, frameTelemetry);
            hasHeader = true;
        }
        if (hasHeader) AppendMenuW(menu, MF_SEPARATOR, 0, null);

        AppendMenuW(menu, MF_STRING | (_state.ActivePreset == "auto" ? MF_CHECKED : 0u), CmdPresetAuto, $"帧率：自动（匹配显示器刷新率）{fpsSuffix}");
        AppendMenuW(menu, MF_STRING | (_state.ActivePreset == "balanced_60" ? MF_CHECKED : 0u), CmdPreset60, $"帧率：流畅省流 · 60 FPS{fpsSuffix}");
        AppendMenuW(menu, MF_STRING | (_state.ActivePreset == "smooth_144" ? MF_CHECKED : 0u), CmdPreset144, $"帧率：高刷清晰 · 144 FPS{fpsSuffix}");
        AppendMenuW(menu, MF_STRING | (_state.ActivePreset == "ultra_240" ? MF_CHECKED : 0u), CmdPreset240, $"帧率：极速原画 · 240 FPS{fpsSuffix}");
        AppendMenuW(menu, MF_SEPARATOR, 0, null);

        IntPtr bitrateMenu = CreatePopupMenu();
        for (int i = 0; i < BitrateChoices.Length; i++)
        {
            int mbps = BitrateChoices[i];
            string label = (mbps == 0 ? "自动码率" : $"{mbps} Mbps") + bitrateSuffix;
            AppendMenuW(bitrateMenu, MF_STRING | (_state.BitrateMbps == mbps ? MF_CHECKED : 0u), CmdBitrateBase + (uint)i, label);
        }
        AppendMenuW(menu, MF_POPUP, (nuint)bitrateMenu,
            (_state.BitrateMbps == 0 ? "码率上限（自动）" : $"码率上限（{_state.BitrateMbps} Mbps）") + bitrateSuffix);

        if (_state.PacketLossWarning && caps.LiveBitrateSwitch)
            AppendMenuW(menu, MF_STRING, CmdQuickDowngrade, "一键降低码率上限（缓解丢帧）");

        AppendMenuW(menu, MF_SEPARATOR, 0, null);
        AppendMenuW(menu, MF_STRING | (_state.Hdr10Active ? MF_CHECKED : 0u), CmdToggleHdr, "HDR10 10-bit 色彩（硬件支持时生效）");
        return menu;
    }

    private IntPtr BuildMorePopupMenu()
    {
        IntPtr menu = CreatePopupMenu();
        if (menu == IntPtr.Zero) return IntPtr.Zero;
        var caps = ActiveCapabilities;

        if (_state.MayControl)
        {
            AppendMenuW(menu, MF_STRING | (caps.Sas ? 0u : MF_GRAYED), CmdChordSas,
                caps.Sas ? "发送 Ctrl + Alt + Del" : "发送 Ctrl + Alt + Del（当前模式不支持）");
            IntPtr chordMenu = CreatePopupMenu();
            AppendMenuW(chordMenu, MF_STRING, CmdChordWin, "Win / Command");
            AppendMenuW(chordMenu, MF_STRING, CmdChordAltTab, "Alt + Tab");
            AppendMenuW(chordMenu, MF_STRING, CmdChordLock, "远端锁屏");
            AppendMenuW(menu, MF_POPUP, (nuint)chordMenu, "更多组合键");

            var mapping = _state.KeyboardMapping ?? new KeyboardMapping();
            IntPtr mapMenu = CreatePopupMenu();
            AppendMenuW(mapMenu, MF_STRING | (mapping.SmartMatch ? MF_CHECKED : 0u), CmdMapSmart, "智能匹配目标系统 (Ctrl ⇄ Cmd)");
            AppendMenuW(mapMenu, MF_STRING | (mapping.PassSystemShortcuts ? MF_CHECKED : 0u), CmdMapPassShortcuts, "透传系统快捷键");
            AppendMenuW(menu, MF_POPUP, (nuint)mapMenu, "键盘映射");

            AppendMenuW(menu, MF_SEPARATOR, 0, null);
            AppendMenuW(menu, MF_STRING | (_state.Muted ? MF_CHECKED : 0u), CmdToggleMute, "远端静音");
            AppendMenuW(menu, MF_STRING | (caps.Clipboard ? (_state.ClipboardSync ? MF_CHECKED : 0u) : MF_GRAYED), CmdToggleClipboard,
                caps.Clipboard ? "剪贴板同步" : "剪贴板同步（当前模式不支持）");
            AppendMenuW(menu, MF_STRING | (_state.RelativeMouseLocked ? MF_CHECKED : 0u), CmdToggleRelativeMouse, "相对鼠标锁定 (Ctrl+Alt+M)");
        }

        AppendMenuW(menu, MF_STRING | (_state.IsViewOnly ? MF_CHECKED : 0u), CmdToggleViewOnly, "仅观看模式");
        AppendMenuW(menu, MF_SEPARATOR, 0, null);
        AppendMenuW(menu, MF_STRING, CmdOpenFiles, "打开文件传输…");
        AppendMenuW(menu, MF_STRING, CmdOpenTerminal, "打开远程终端…");
        AppendMenuW(menu, MF_SEPARATOR, 0, null);

        string transportSuffix = caps.LiveTransportSwitch ? "" : "（重连生效）";
        IntPtr transportMenu = CreatePopupMenu();
        AppendMenuW(transportMenu, MF_STRING | (_state.TransportMode == "auto" ? MF_CHECKED : 0u), CmdTransportAuto, $"自动选路{transportSuffix}");
        AppendMenuW(transportMenu, MF_STRING | (_state.TransportMode == "kfr_udp_fec" ? MF_CHECKED : 0u), CmdTransportUdp, $"高速直连 (UDP){transportSuffix}");
        AppendMenuW(transportMenu, MF_STRING | (_state.TransportMode == "usb_wired" ? MF_CHECKED : 0u), CmdTransportUsb, $"USB 有线直通{transportSuffix}");
        AppendMenuW(transportMenu, MF_STRING | (_state.TransportMode == "rustdesk_compat" ? MF_CHECKED : 0u), CmdTransportCompat, $"标准兼容模式{transportSuffix}");
        AppendMenuW(menu, MF_POPUP, (nuint)transportMenu, $"传输协议{transportSuffix}");
        return menu;
    }

    private IntPtr BuildFullPopupMenu()
    {
        IntPtr menu = CreatePopupMenu();
        if (menu == IntPtr.Zero) return IntPtr.Zero;
        var caps = ActiveCapabilities;
        string fpsSuffix = caps.LiveFpsSwitch ? "" : "（重连生效）";

        string summary = string.IsNullOrWhiteSpace(_state.QualityLine)
            ? $"{_state.DeviceName} · {_state.StatusText}"
            : _state.QualityLine;
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, summary);
        if (BuildFrameTelemetryMenuLine() is { } frameTelemetry)
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, frameTelemetry);
        if (!string.IsNullOrWhiteSpace(_state.EngineLabel))
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, $"模式：{_state.EngineLabel}");
        if (_state.StaleFrameWarning)
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, "状态：等待远端响应（已暂停本地输入）");
        AppendMenuW(menu, MF_SEPARATOR, 0, null);

        if (!_state.IsLocalPreview)
        {
            if (_state.Displays is { Length: > 0 })
            {
                if (caps.LiveDisplaySwitch)
                {
                    IntPtr dispSub = BuildDisplayPopupMenu();
                    if (dispSub != IntPtr.Zero) AppendMenuW(menu, MF_POPUP, (nuint)dispSub, "切换显示器");
                }
                else
                {
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, "切换显示器（当前模式不支持）");
                }
            }

            IntPtr qualitySub = BuildQualityPopupMenu();
            if (qualitySub != IntPtr.Zero)
                AppendMenuW(menu, MF_POPUP, (nuint)qualitySub, $"画质与帧率（{_state.TargetFps} FPS）{fpsSuffix}");
            AppendMenuW(menu, MF_SEPARATOR, 0, null);

            if (_state.MayControl)
            {
                AppendMenuW(menu, MF_STRING | (caps.Sas ? 0u : MF_GRAYED), CmdChordSas,
                    caps.Sas ? "发送 Ctrl + Alt + Del" : "发送 Ctrl + Alt + Del（当前模式不支持）");
                AppendMenuW(menu, MF_STRING | (caps.LivePrivacyMode ? (_state.PrivacyActive ? MF_CHECKED : 0u) : MF_GRAYED), CmdTogglePrivacy,
                    caps.LivePrivacyMode ? "防窥隐私屏" : "防窥隐私屏（当前模式不支持）");
                AppendMenuW(menu, MF_STRING | (_state.Muted ? MF_CHECKED : 0u), CmdToggleMute, "远端静音");
                AppendMenuW(menu, MF_STRING | (caps.Clipboard ? (_state.ClipboardSync ? MF_CHECKED : 0u) : MF_GRAYED), CmdToggleClipboard,
                    caps.Clipboard ? "剪贴板同步" : "剪贴板同步（当前模式不支持）");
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
        var caps = ActiveCapabilities;
        if (cmd >= CmdDisplayBase && cmd < CmdDisplayBase + 64)
        {
            if (caps.LiveDisplaySwitch) _actions.SelectDisplay(cmd - CmdDisplayBase);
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
            case CmdChordSas: if (caps.Sas) _actions.SendKeyChord(StreamKeyChord.Sas); break;
            case CmdChordWin: _actions.SendKeyChord(StreamKeyChord.WinOrCmd); break;
            case CmdChordAltTab: _actions.SendKeyChord(StreamKeyChord.AltTab); break;
            case CmdChordLock: _actions.SendKeyChord(StreamKeyChord.LockScreen); break;
            case CmdMapSmart: _actions.UpdateMapping(mapping with { SmartMatch = !mapping.SmartMatch }); break;
            case CmdMapPassShortcuts: _actions.UpdateMapping(mapping with { PassSystemShortcuts = !mapping.PassSystemShortcuts }); break;
            case CmdTogglePrivacy: if (caps.LivePrivacyMode) _actions.TogglePrivacy(); break;
            case CmdToggleMute: _actions.ToggleMute(); break;
            case CmdToggleClipboard: if (caps.Clipboard) _actions.ToggleClipboard(); break;
            case CmdToggleRelativeMouse: _actions.ToggleRelativeMouse(); break;
            case CmdToggleViewOnly: _actions.ToggleViewOnly(); break;
            case CmdToggleFullscreen: _actions.ToggleFullscreen(); break;
            case CmdToggleHdr: _actions.ToggleHdr(); break;
            case CmdQuickDowngrade: if (caps.LiveBitrateSwitch) _actions.QuickDowngradeBitrate(); break;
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
    [DllImport("user32.dll")] private static extern bool IsIconic(IntPtr hwnd);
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
    [DllImport("gdi32.dll")] private static extern IntPtr CreateCompatibleDC(IntPtr hdc);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateCompatibleBitmap(IntPtr hdc, int cx, int cy);
    [DllImport("gdi32.dll")] private static extern bool BitBlt(IntPtr hdc, int x, int y, int cx, int cy, IntPtr hdcSrc, int x1, int y1, uint rop);
    [DllImport("gdi32.dll")] private static extern bool DeleteDC(IntPtr hdc);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateSolidBrush(uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr CreatePen(int style, int width, uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr SelectObject(IntPtr hdc, IntPtr obj);
    [DllImport("gdi32.dll")] private static extern bool DeleteObject(IntPtr obj);
    [DllImport("gdi32.dll")] private static extern bool RoundRect(IntPtr hdc, int l, int t, int r, int b, int w, int h);
    [DllImport("gdi32.dll")] private static extern bool Ellipse(IntPtr hdc, int l, int t, int r, int b);
    [DllImport("gdi32.dll")] private static extern bool MoveToEx(IntPtr hdc, int x, int y, IntPtr lppt);
    [DllImport("gdi32.dll")] private static extern bool LineTo(IntPtr hdc, int x, int y);
    [DllImport("gdi32.dll")] private static extern int SetBkMode(IntPtr hdc, int mode);
    [DllImport("gdi32.dll")] private static extern uint SetTextColor(IntPtr hdc, uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateRoundRectRgn(int l, int t, int r, int b, int w, int h);
    [DllImport("gdi32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr CreateFontW(int h, int w, int esc, int ori, int weight, uint italic, uint under, uint strike, uint cs, uint outP, uint clipP, uint qual, uint pitch, string face);
    [DllImport("gdi32.dll", CharSet = CharSet.Unicode)] private static extern bool GetTextExtentPoint32W(IntPtr hdc, string text, int count, out SIZE sz);
}
