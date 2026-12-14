// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) RustDesk Authors (AGPL-3.0, commit e78e6ab)
// Adapted from RustDesk Windows WH_KEYBOARD_LL foreground keyboard capture hook.

using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Views;

/// <summary>
/// Foreground-scoped Win32 <c>WH_KEYBOARD_LL</c> hook for <see cref="StreamSessionWindow"/>.
/// Captures system chords (<c>Alt+Tab</c>, <c>Win</c>, <c>Space</c>, etc.) when the remote stream window
/// is the active foreground window, without blocking keys when the user switches to another local app.
/// </summary>
internal sealed class Win32KeyboardHook : IDisposable
{
    private const int WH_KEYBOARD_LL = 13;
    private const int WM_KEYDOWN = 0x0100;
    private const int WM_KEYUP = 0x0101;
    private const int WM_SYSKEYDOWN = 0x0104;
    private const int WM_SYSKEYUP = 0x0105;
    private const uint LLKHF_EXTENDED = 0x01;
    private const uint LLKHF_INJECTED = 0x10;
    private const uint MAPVK_VK_TO_VSC_EX = 4;
    internal const uint VkPause = 0x13;
    private const uint VkCancel = 0x03;
    internal const int VkProcessKey = 0xE5;
    private const int VkCapital = 0x14;
    private const int VkControl = 0x11;
    private const int VkMenu = 0x12;
    private const uint VkLShift = 0xA0;
    private const uint VkRShift = 0xA1;
    private const uint VkLControl = 0xA2;
    private const uint VkRControl = 0xA3;
    private const uint VkLMenu = 0xA4;
    private const uint VkRMenu = 0xA5;
    private const uint VkF11 = 0x7A;
    private const uint DoubleTapMilliseconds = 400;
    internal const uint WmHotKey = 0x0312;
    private const int EscapeHotKeyId = 0x4B46;
    private const uint ModAlt = 0x0001;
    private const uint ModControl = 0x0002;
    private const uint ModNoRepeat = 0x4000;

    private delegate IntPtr LowLevelKeyboardProc(int nCode, IntPtr wParam, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential)]
    private struct KBDLLHOOKSTRUCT
    {
        public uint vkCode;
        public uint scanCode;
        public uint flags;
        public uint time;
        public nuint dwExtraInfo;
    }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr SetWindowsHookExW(int idHook, LowLevelKeyboardProc lpfn, IntPtr hMod, uint dwThreadId);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool UnhookWindowsHookEx(IntPtr hhk);

    [DllImport("user32.dll")]
    private static extern IntPtr CallNextHookEx(IntPtr hhk, int nCode, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    private static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll")]
    private static extern uint MapVirtualKeyW(uint uCode, uint uMapType);

    [DllImport("user32.dll")]
    private static extern short GetKeyState(int virtualKey);

    [DllImport("user32.dll")]
    private static extern short GetAsyncKeyState(int virtualKey);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool RegisterHotKey(IntPtr hwnd, int id, uint modifiers, uint virtualKey);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool UnregisterHotKey(IntPtr hwnd, int id);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetModuleHandleW(string? lpModuleName);

    private readonly IntPtr _targetHwnd;
    private readonly Action<ushort, bool> _onKeyEvent;
    private readonly Action _onReleaseKeys;
    private readonly Action? _onToggleRelativeMouse;
    private readonly Action? _onToggleFullscreen;
    private readonly Action? _onOpenHudMenu;
    private readonly Action<bool>? _onSyncCapsLock;
    private readonly LowLevelKeyboardProc _proc;
    private readonly HashSet<uint> _physicalKeys = [];
    private readonly HashSet<uint> _localKeys = [];
    private uint? _rightCtrlTap;
    private uint? _toggleKey;
    private IntPtr _hookHandle;
    private bool _disposed;
    private bool _inputActive;
    private bool _hotKeyRegistered;
    public bool IsViewOnly { get; set; }
    public bool CaptureSystemShortcuts { get; set; }
    public bool CapturePaused { get; private set; }
    public bool IsCapturing => InputActive && !IsViewOnly && CaptureSystemShortcuts && !CapturePaused;
    public static bool CapsLockOn => (GetKeyState(VkCapital) & 1) != 0;
    public event Action<bool>? CapturePausedChanged;

    public bool InputActive
    {
        get => _inputActive;
        set
        {
            if (_inputActive == value) return;
            _inputActive = value;
            _physicalKeys.Clear();
            _localKeys.Clear();
            _rightCtrlTap = _toggleKey = null;
            if (value)
            {
                SyncHeldModifier(VkLControl);
                SyncHeldModifier(VkRControl);
                SyncHeldModifier(VkLMenu);
                SyncHeldModifier(VkRMenu);
                RegisterEscapeHotKey();
                _onSyncCapsLock?.Invoke(CapsLockOn);
            }
            else
            {
                UnregisterEscapeHotKey();
                _onReleaseKeys();
            }
        }
    }

    private void SyncHeldModifier(uint key)
    {
        if (GetAsyncKeyState((int)key) >= 0) return;
        _physicalKeys.Add(key);
        _localKeys.Add(key);
    }

    public Win32KeyboardHook(
        IntPtr targetHwnd,
        Action<ushort, bool> onKeyEvent,
        Action onReleaseKeys,
        Action<bool>? onSyncCapsLock = null,
        Action? onToggleRelativeMouse = null,
        Action? onToggleFullscreen = null,
        Action? onOpenHudMenu = null)
    {
        _targetHwnd = targetHwnd;
        _onKeyEvent = onKeyEvent;
        _onReleaseKeys = onReleaseKeys;
        _onSyncCapsLock = onSyncCapsLock;
        _onToggleRelativeMouse = onToggleRelativeMouse;
        _onToggleFullscreen = onToggleFullscreen;
        _onOpenHudMenu = onOpenHudMenu;
        _proc = HookCallback;
    }

    public void SetCapturePaused(bool paused)
    {
        if (CapturePaused == paused) return;
        CapturePaused = paused;
        if (paused) _onReleaseKeys();
        CapturePausedChanged?.Invoke(paused);
    }

    internal static bool IsCtrlAltDown() =>
        GetKeyState(VkControl) < 0 && GetKeyState(VkMenu) < 0;

    internal static bool IsPauseKey(uint key) => key is VkPause or VkCancel;

    public bool HandleHotKeyMessage(IntPtr wParam)
    {
        if (wParam != (IntPtr)EscapeHotKeyId) return false;
        if (!_disposed && InputActive && !IsViewOnly && GetForegroundWindow() == _targetHwnd)
            SetCapturePaused(!CapturePaused);
        return true;
    }

    private void RegisterEscapeHotKey()
    {
        if (_hotKeyRegistered) return;
        _hotKeyRegistered = RegisterHotKey(_targetHwnd, EscapeHotKeyId, ModControl | ModAlt | ModNoRepeat, VkPause);
        if (!_hotKeyRegistered)
            System.Diagnostics.Trace.TraceWarning(new Win32Exception(Marshal.GetLastWin32Error()).Message);
    }

    private void UnregisterEscapeHotKey()
    {
        if (!_hotKeyRegistered) return;
        if (UnregisterHotKey(_targetHwnd, EscapeHotKeyId)) _hotKeyRegistered = false;
        else System.Diagnostics.Trace.TraceWarning(new Win32Exception(Marshal.GetLastWin32Error()).Message);
    }

    public void Install()
    {
        if (_disposed || _hookHandle != IntPtr.Zero) return;
        IntPtr hMod = GetModuleHandleW(null);
        _hookHandle = SetWindowsHookExW(WH_KEYBOARD_LL, _proc, hMod, 0);
        if (_hookHandle == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
    }

    private IntPtr HookCallback(int nCode, IntPtr wParam, IntPtr lParam)
    {
        if (nCode >= 0 && !_disposed && !IsViewOnly && InputActive &&
            GetForegroundWindow() == _targetHwnd)
        {
            int msg = wParam.ToInt32();
            bool isDown = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            bool isUp = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if (isDown || isUp)
            {
                var info = Marshal.PtrToStructure<KBDLLHOOKSTRUCT>(lParam);
                if ((info.flags & LLKHF_INJECTED) == 0 && HandleKey(info, isDown))
                    return (IntPtr)1;
            }
        }
        return CallNextHookEx(_hookHandle, nCode, wParam, lParam);
    }

    private bool HandleKey(KBDLLHOOKSTRUCT info, bool down)
    {
        uint key = info.vkCode;
        bool pauseKey = IsPauseKey(key);
        bool firstDown = down && (pauseKey || _physicalKeys.Add(key));
        if (!down) _physicalKeys.Remove(key);

        if (_toggleKey == key)
        {
            if (!down)
            {
                _toggleKey = null;
                return true;
            }
            // Pause 可能没有对应的 key-up。下一次按下仍然可以切换捕获。
            if (!pauseKey) return true;
            _toggleKey = null;
        }

        bool doubleTap = firstDown && key == VkRControl && _rightCtrlTap is { } tap &&
            unchecked(info.time - tap) <= DoubleTapMilliseconds;
        if (key != VkRControl) _rightCtrlTap = null;
        else if (firstDown) _rightCtrlTap = info.time;
        bool ctrlAlt =
            (_physicalKeys.Contains(VkLControl) || _physicalKeys.Contains(VkRControl)) &&
            (_physicalKeys.Contains(VkLMenu) || _physicalKeys.Contains(VkRMenu));
        bool shift = _physicalKeys.Contains(VkLShift) || _physicalKeys.Contains(VkRShift);
        if (firstDown && key == VkF11 && _onToggleFullscreen is { } toggleFs)
        {
            _toggleKey = key;
            toggleFs();
            return true;
        }
        if (firstDown && key == 'H' && ctrlAlt && shift && _onOpenHudMenu is { } openHud)
        {
            _toggleKey = key;
            openHud();
            return true;
        }
        if (firstDown && key == 'M' && ctrlAlt && _onToggleRelativeMouse is { } toggle)
        {
            _toggleKey = key;
            toggle();
            return true;
        }
        bool ctrlAltPause = firstDown && pauseKey && ctrlAlt;
        if (ctrlAltPause && key == VkPause && _hotKeyRegistered && !IsCapturing &&
            (_localKeys.Contains(VkLControl) || _localKeys.Contains(VkRControl)) &&
            (_localKeys.Contains(VkLMenu) || _localKeys.Contains(VkRMenu)))
            return false;
        if (doubleTap || ctrlAltPause)
        {
            _rightCtrlTap = null;
            _toggleKey = key;
            SetCapturePaused(!CapturePaused);
            return true;
        }

        if (!down && _localKeys.Remove(key)) return false;
        if (!IsCapturing || _localKeys.Contains(key))
        {
            if (down) _localKeys.Add(key);
            return false;
        }
        ushort scancode = ResolveSet1Scancode(key, info.scanCode, (info.flags & LLKHF_EXTENDED) != 0);
        if (scancode == 0) return false;
        _onKeyEvent(scancode, down);
        return true;
    }

    internal static ushort ResolveSet1Scancode(uint vkCode, uint rawScanCode, bool isExtended)
    {
        uint sc = rawScanCode & 0xFFu;
        bool ext = isExtended;
        if (sc == 0 && vkCode != 0)
        {
            uint mapped = MapVirtualKeyW(vkCode, MAPVK_VK_TO_VSC_EX);
            sc = mapped & 0xFFu;
            if ((mapped & 0xFF00u) == 0xE000u) ext = true;
        }
        if (sc == 0) return 0;
        // 右 Shift (0x36) 与 NumLock/Pause (0x45) 在 Set 1 中有独立扫描码，不带 0xE0 扩展前缀，
        // 但 Windows WH_KEYBOARD_LL 与 XAML KeyStatus 可能为它们置位 extended 标志。
        if (sc is 0x36u or 0x45u) ext = false;
        return (ushort)(sc | (ext ? 0xE000u : 0u));
    }

    public void Dispose()
    {
        if (_disposed) return;
        InputActive = false;
        UnregisterEscapeHotKey();
        _disposed = true;
        if (_hookHandle != IntPtr.Zero)
        {
            if (!UnhookWindowsHookEx(_hookHandle))
                System.Diagnostics.Debug.WriteLine(new Win32Exception(Marshal.GetLastWin32Error()));
            _hookHandle = IntPtr.Zero;
        }
    }
}
