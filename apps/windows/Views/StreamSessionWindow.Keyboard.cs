using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;

namespace KenFutRemote.WinUI.Views;

public sealed partial class StreamSessionWindow
{
    private KeyboardMapping _directFlipMapping = new();
    private bool _imeComposing;
    private bool _imeProcessKey;
    private char _imeHighSurrogate;
    private IntPtr _hotKeySubclassHwnd;
    internal bool LocalCapsLockOn { get; private set; }
    private bool VideoHasFocus =>
        VideoInputSurface.FocusState != FocusState.Unfocused || ImeInput.FocusState != FocusState.Unfocused;
    private bool HookActive => _keyboardHook?.IsCapturing == true;
    private bool CanRouteVideoKeys =>
        !_hudMenuOpen && VideoHasFocus && AllowMainRemoteInput && _keyboardHook?.CapturePaused != true;

    private void OnRootPreviewKeyDown(object sender, KeyRoutedEventArgs e) => OnVideoKey(e, pressed: true);
    private void OnRootPreviewKeyUp(object sender, KeyRoutedEventArgs e) => OnVideoKey(e, pressed: false);

    private void OnVideoKey(KeyRoutedEventArgs e, bool pressed)
    {
        if (HandleRelativeMouseShortcut(e, pressed)) return;
        if (!CanRouteVideoKeys || InputSink is not { } client || HookActive) return;
        if ((int)e.Key == Win32KeyboardHook.VkProcessKey)
        {
            if (pressed) _imeProcessKey = true;
            return;
        }
        if (_imeComposing) return;
        if (pressed) _imeProcessKey = false;
        e.Handled = true;
        _inputRouter.OnKey(client, e, pressed);
    }

    private void OnVideoCharacterReceived(UIElement sender, CharacterReceivedRoutedEventArgs args)
    {
        if (!CanRouteVideoKeys || HookActive || _imeComposing || InputSink is not { } client) return;
        char character = args.Character;
        if (char.IsHighSurrogate(character))
        {
            _imeHighSurrogate = character;
            args.Handled = true;
            return;
        }
        char high = _imeHighSurrogate;
        _imeHighSurrogate = '\0';
        if (char.IsControl(character) || (character < 0x80 && !_imeProcessKey)) return;

        if (char.IsLowSurrogate(character))
        {
            if (high == '\0') return;
            client.SendText(new string(new[] { high, character }));
        }
        else client.SendText(character.ToString());
        args.Handled = true;
    }

    private void OnImeCompositionStarted(TextBox sender, TextCompositionStartedEventArgs args)
    {
        _imeComposing = true;
        if (InputSink is { } client) _inputRouter.ReleaseKeys(client);
    }

    private void OnImeCompositionEnded(TextBox sender, TextCompositionEndedEventArgs args)
    {
        _imeComposing = _imeProcessKey = false;
        string text = sender.Text;
        if (CanRouteVideoKeys && !HookActive && InputSink is { } client &&
            args.StartIndex >= 0 && args.Length > 0 && args.StartIndex <= text.Length - args.Length)
            client.SendText(text.Substring(args.StartIndex, args.Length));
        ClearImeText(sender);
    }

    private void OnImeTextChanged(object sender, TextChangedEventArgs args)
    {
        if (!_imeComposing && sender is TextBox textBox) ClearImeText(textBox);
    }

    private void ClearImeText(TextBox textBox)
    {
        if (textBox.Text.Length > 0)
            DispatcherQueue.TryEnqueue(() =>
            {
                if (!_imeComposing) textBox.Text = "";
            });
    }

    private void RestoreVideoFocus()
    {
        if (_hudMenuOpen || _disconnectNotified || IsTool || _authDialog is not null || _directFlipWindow is not null)
            return;
        bool capture = _keyboardHook is { CaptureSystemShortcuts: true, CapturePaused: false };
        UIElement target = AllowMainRemoteInput && !capture ? ImeInput : VideoInputSurface;
        bool focused = target.Focus(FocusState.Programmatic);
        if (!focused && ReferenceEquals(target, ImeInput))
            focused = VideoInputSurface.Focus(FocusState.Programmatic);
        if (_keyboardHook is { } hook) hook.InputActive = focused && AllowMainRemoteInput;
    }

    private void OnVideoLostFocus(object sender, RoutedEventArgs e)
    {
        if (!VideoHasFocus) ReleaseMainWindowInput();
    }

    private void ReleaseMainWindowInput()
    {
        UnlockRelativeMouse();
        if (_keyboardHook is { } hook) hook.InputActive = false;
        if (_directFlipWindow is null && InputSink is { } client) _inputRouter.ReleaseAllInputs(client);
        _imeProcessKey = false;
        _imeHighSurrogate = '\0';
    }

    private void SuspendRemoteInput()
    {
        ReleaseMainWindowInput();
        _directFlipWindow?.SetRemoteInputEnabled(false);
        _clipboard?.SetEnabled(false);
        _capsuleBar.SetClipboardSync(_clipboardSyncEnabled, available: false);
    }

    private void UpdateRemoteControlAvailability()
    {
        bool allowed = AllowRemoteInput;
        _directFlipWindow?.SetRemoteInputEnabled(allowed);
        if (!AllowMainRemoteInput) UnlockRelativeMouse();
        else UpdateRelativeMouseControl();
        UpdateClipboardSync();
    }
}
