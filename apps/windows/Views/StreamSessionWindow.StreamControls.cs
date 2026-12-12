using System.ComponentModel;
using KenFutRemote.WinUI.Bridge;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml.Input;
using Windows.Foundation;
using Windows.Graphics;
using Windows.System;
using WinRT.Interop;

namespace KenFutRemote.WinUI.Views;

public sealed partial class StreamSessionWindow
{
    private readonly SemaphoreSlim _presetChange = new(1);
    private bool _transportChanging;
    private bool _bitrateChanging;
    private readonly Win32RelativeMouseLock _relativeMouseLock = new();
    private bool _relativeShortcutDown;
    private RectInt32? _windowedBounds;

    private bool CanLockRelativeMouse =>
        AllowMainRemoteInput && !_hudMenuOpen && _keyboardHook?.CapturePaused != true && _hotKeySubclassHwnd != IntPtr.Zero;

    private bool HandleRelativeMouseShortcut(KeyRoutedEventArgs e, bool pressed)
    {
        if (e.Key != VirtualKey.M) return false;
        if (pressed && !_relativeShortcutDown)
        {
            if (!CanLockRelativeMouse || !Win32KeyboardHook.IsCtrlAltDown()) return false;
            _relativeShortcutDown = true;
            if (!e.KeyStatus.WasKeyDown) ToggleRelativeMouse();
        }
        if (!_relativeShortcutDown) return false;
        if (!pressed) _relativeShortcutDown = false;
        e.Handled = true;
        return true;
    }

    private void ToggleRelativeMouse()
    {
        if (_relativeMouseLock.NeedsRelease)
        {
            UnlockRelativeMouse();
            return;
        }
        if (!CanLockRelativeMouse || !Win32RelativeMouseLock.IsForegroundWindow(_hotKeySubclassHwnd)) return;
        RestoreVideoFocus();
        if (!VideoHasFocus || !TryGetVideoClientRect(out var rect)) return;
        try { _relativeMouseLock.Lock(_hotKeySubclassHwnd, rect); }
        catch (Win32Exception error) { ReportRelativeMouseError(error); }
        UpdateRelativeMouseControl();
    }

    private void UnlockRelativeMouse()
    {
        try { _relativeMouseLock.Unlock(); }
        catch (Win32Exception error) { ReportRelativeMouseError(error); }
        UpdateRelativeMouseControl();
    }

    private void UpdateRelativeMouseControl()
    {
        _inputRouter.RelativeMouseLocked = _relativeMouseLock.IsLocked;
        _capsuleBar.SetRelativeMouseLock(_relativeMouseLock.NeedsRelease, CanLockRelativeMouse);
    }

    private void UpdateRelativeMouseClip()
    {
        if (!_relativeMouseLock.IsLocked) return;
        try
        {
            if (TryGetVideoClientRect(out var rect)) _relativeMouseLock.UpdateClip(_hotKeySubclassHwnd, rect);
            else UnlockRelativeMouse();
        }
        catch (Win32Exception error)
        {
            UnlockRelativeMouse();
            ReportRelativeMouseError(error);
        }
    }

    private bool TryGetVideoClientRect(out RectInt32 rect)
    {
        rect = default;
        if (VideoInputSurface.XamlRoot is not { } root || Content is null ||
            _inputRouter.RemoteVideoWidth <= 0 || _inputRouter.RemoteVideoHeight <= 0) return false;
        double width = VideoInputSurface.ActualWidth;
        double height = VideoInputSurface.ActualHeight;
        double fit = Math.Min(width / _inputRouter.RemoteVideoWidth, height / _inputRouter.RemoteVideoHeight);
        double videoWidth = _inputRouter.RemoteVideoWidth * fit;
        double videoHeight = _inputRouter.RemoteVideoHeight * fit;
        var origin = VideoInputSurface.TransformToVisual(Content).TransformPoint(
            new Point((width - videoWidth) / 2, (height - videoHeight) / 2));
        double scale = root.RasterizationScale;
        int x = (int)Math.Ceiling(origin.X * scale);
        int y = (int)Math.Ceiling(origin.Y * scale);
        rect = new RectInt32(x, y, (int)Math.Floor((origin.X + videoWidth) * scale) - x,
            (int)Math.Floor((origin.Y + videoHeight) * scale) - y);
        return rect.Width > 0 && rect.Height > 0;
    }

    private void ForwardRelativeMouse(IntPtr rawInput)
    {
        if (!_relativeMouseLock.IsLocked || !CanLockRelativeMouse || InputSink is not { } sink) return;
        try { _relativeMouseLock.Forward(rawInput, sink); }
        catch (Win32Exception error)
        {
            UnlockRelativeMouse();
            ReportRelativeMouseError(error);
        }
    }

    private void ReportRelativeMouseError(Win32Exception error)
    {
        System.Diagnostics.Trace.TraceWarning(error.Message);
        _capsuleBar.SetNotice($"无法更新相对鼠标锁定（{error.NativeErrorCode}），请重试。");
    }

    private void SaveWindowedBounds()
    {
        var position = AppWindow.Position;
        var size = AppWindow.Size;
        _windowedBounds = new RectInt32(position.X, position.Y, size.Width, size.Height);
    }

    private void RestoreWindowedBounds()
    {
        if (AppWindow.Presenter.Kind != AppWindowPresenterKind.Overlapped || _windowedBounds is not { } bounds)
            return;
        _windowedBounds = null;
        AppWindow.MoveAndResize(bounds);
    }

    private string? RpcPeerId =>
        _target?.PeerId is { Length: > 0 } peerId && !peerId.Contains(':') ? peerId : null;

    private async Task SyncInitialStreamProfileAsync(ulong handle)
    {
        try
        {
            await ApplyStreamPresetAsync(handle, _activePreset, _activeTargetFps);
            if (_rdSession != handle || _disconnectNotified) return;
            var codec = await _shell.RustDesk.SetPreferredCodecAsync(_shell.PreferredCodec, RpcPeerId, handle);
            if (!codec.Ok) throw new KfrRdBridgeException("首选编码器未设置，请重试。");
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && !_disconnectNotified) _capsuleBar.SetNotice(error.Message);
        }
    }

    private async Task ApplyStreamPresetAsync(ulong handle, string preset, int targetFps)
    {
        await _presetChange.WaitAsync();
        try
        {
            if (_rdSession != handle || _disconnectNotified || _activePreset != preset) return;
            string effective = AppShellController.ResolveEffectivePreset(preset, _displayRefreshHz);
            var result = await _shell.RustDesk.SetStreamPresetAsync(effective, RpcPeerId, handle);
            if (_rdSession != handle || _disconnectNotified || _activePreset != preset) return;
            if (!result.Ok) throw new KfrRdBridgeException("串流预设未设置，请重试。");
            if (result.TargetFps != targetFps)
                await Task.Run(() => _shell.RustDesk.SetFps(handle, (uint)targetFps));
        }
        finally { _presetChange.Release(); }
    }

    private async void SetTransportMode(string mode)
    {
        if (_transportChanging || !TryGetStreamControlSession(out ulong handle)) return;
        _transportChanging = true;
        _capsuleBar.SetTransportChanging(true);
        try
        {
            var result = await _shell.RustDesk.SetTransportModeAsync(mode, RpcPeerId, handle);
            if (!result.Ok) throw new KfrRdBridgeException("传输协议未切换，请重试。");
            if (_rdSession == handle && !_disconnectNotified) _capsuleBar.SetNotice(null);
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && !_disconnectNotified) _capsuleBar.SetNotice(error.Message);
        }
        finally
        {
            _transportChanging = false;
            if (!_disconnectNotified) _capsuleBar.SetTransportChanging(false);
        }
    }

    private async void SetStreamBitrate(int mbps)
    {
        if (_bitrateChanging || !TryGetStreamControlSession(out ulong handle)) return;
        _bitrateChanging = true;
        _capsuleBar.SetBitrateChanging(true);
        try
        {
            var current = await _shell.RustDesk.GetStreamBitrateAsync();
            if (_rdSession != handle || _disconnectNotified) return;
            var result = await _shell.RustDesk.SetStreamBitrateAsync(mbps, current.Chroma444, RpcPeerId, handle);
            if (!result.Ok) throw new KfrRdBridgeException("串流码率未设置，请重试。");
            if (_rdSession == handle && !_disconnectNotified)
            {
                _capsuleBar.SetStreamBitrate(result.BitrateMbps);
                _capsuleBar.SetNotice(null);
            }
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle && !_disconnectNotified) _capsuleBar.SetNotice(error.Message);
        }
        finally
        {
            _bitrateChanging = false;
            if (!_disconnectNotified) _capsuleBar.SetBitrateChanging(false);
        }
    }

    private bool TryGetStreamControlSession(out ulong handle)
    {
        handle = _rdSession;
        if (_mediaReady && handle != 0 && !_disconnectNotified && !_reconnecting) return true;
        _capsuleBar.SetNotice("远端连接建立后即可调整串流参数。");
        return false;
    }

    private void ToggleClipboardSync()
    {
        _clipboardSyncEnabled = !_clipboardSyncEnabled;
        UpdateClipboardSync();
    }

    private void UpdateClipboardSync()
    {
        _clipboard?.SetEnabled(AllowRemoteInput && _clipboardSyncEnabled);
        _capsuleBar.SetClipboardSync(_clipboardSyncEnabled, available: AllowRemoteInput && _clipboard is not null);
    }
}
