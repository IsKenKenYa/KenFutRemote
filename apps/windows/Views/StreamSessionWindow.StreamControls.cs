using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Views;

public sealed partial class StreamSessionWindow
{
    private readonly SemaphoreSlim _presetChange = new(1);
    private bool _transportChanging;
    private bool _bitrateChanging;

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
