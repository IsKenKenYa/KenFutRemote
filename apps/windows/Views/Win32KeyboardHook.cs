// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) RustDesk Authors (AGPL-3.0, commit e78e6ab)
// Adapted from RustDesk Windows WH_KEYBOARD_LL foreground keyboard capture hook.

using System;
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
    private static extern short GetAsyncKeyState(int vKey);

    [DllImport("user32.dll")]
    private static extern uint MapVirtualKeyW(uint uCode, uint uMapType);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetModuleHandleW(string? lpModuleName);

    private readonly IntPtr _targetHwnd;
    private readonly Func<bool> _shouldCapture;
    private readonly Action<ushort, bool, byte> _onKeyEvent;
    private readonly bool _swapCtrlCmd;
    private readonly LowLevelKeyboardProc _proc;
    private IntPtr _hookHandle;
    private bool _disposed;

    public Win32KeyboardHook(
        IntPtr targetHwnd,
        bool swapCtrlCmd,
        Func<bool> shouldCapture,
        Action<ushort, bool, byte> onKeyEvent)
    {
        _targetHwnd = targetHwnd;
        _swapCtrlCmd = swapCtrlCmd;
        _shouldCapture = shouldCapture;
        _onKeyEvent = onKeyEvent;
        _proc = HookCallback;
    }

    public void Install()
    {
        if (_disposed || _hookHandle != IntPtr.Zero) return;
        IntPtr hMod = GetModuleHandleW(null);
        _hookHandle = SetWindowsHookExW(WH_KEYBOARD_LL, _proc, hMod, 0);
    }

    private IntPtr HookCallback(int nCode, IntPtr wParam, IntPtr lParam)
    {
        if (nCode >= 0 && !_disposed && _shouldCapture() && GetForegroundWindow() == _targetHwnd)
        {
            int msg = wParam.ToInt32();
            bool isDown = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            bool isUp = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if (isDown || isUp)
            {
                var info = Marshal.PtrToStructure<KBDLLHOOKSTRUCT>(lParam);
                if ((info.flags & LLKHF_INJECTED) == 0)
                {
                    ushort sc = ResolveSet1Scancode(info.vkCode, info.scanCode, (info.flags & LLKHF_EXTENDED) != 0);
                    if (sc != 0)
                    {
                        byte mods = CurrentModifiers();
                        _onKeyEvent(sc, isDown, mods);
                        return (IntPtr)1;
                    }
                }
            }
        }
        return CallNextHookEx(_hookHandle, nCode, wParam, lParam);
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
        return (ushort)(sc | (ext ? 0xE000u : 0u));
    }

    private byte CurrentModifiers()
    {
        byte mods = 0;
        if ((GetAsyncKeyState(0x10) & 0x8000) != 0) mods |= 0x01; // VK_SHIFT
        if ((GetAsyncKeyState(0x11) & 0x8000) != 0) mods |= 0x02; // VK_CONTROL
        if ((GetAsyncKeyState(0x12) & 0x8000) != 0) mods |= 0x04; // VK_MENU (Alt)
        if (((GetAsyncKeyState(0x5B) | GetAsyncKeyState(0x5C)) & 0x8000) != 0) mods |= 0x08; // VK_LWIN / VK_RWIN
        if (_swapCtrlCmd) mods |= 0x10;
        return mods;
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        if (_hookHandle != IntPtr.Zero)
        {
            UnhookWindowsHookEx(_hookHandle);
            _hookHandle = IntPtr.Zero;
        }
    }
}
