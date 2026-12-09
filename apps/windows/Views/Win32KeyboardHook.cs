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

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetModuleHandleW(string? lpModuleName);

    private readonly IntPtr _targetHwnd;
    private readonly Action<ushort, bool> _onKeyEvent;
    private readonly LowLevelKeyboardProc _proc;
    private IntPtr _hookHandle;
    private bool _disposed;
    public bool IsViewOnly { get; set; }
    public bool CaptureSystemShortcuts { get; set; }
    public bool InputActive { get; set; }

    public Win32KeyboardHook(
        IntPtr targetHwnd,
        Action<ushort, bool> onKeyEvent)
    {
        _targetHwnd = targetHwnd;
        _onKeyEvent = onKeyEvent;
        _proc = HookCallback;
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
            CaptureSystemShortcuts && GetForegroundWindow() == _targetHwnd)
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
                        _onKeyEvent(sc, isDown);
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

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        if (_hookHandle != IntPtr.Zero)
        {
            if (!UnhookWindowsHookEx(_hookHandle))
                System.Diagnostics.Debug.WriteLine(new Win32Exception(Marshal.GetLastWin32Error()));
            _hookHandle = IntPtr.Zero;
        }
    }
}
