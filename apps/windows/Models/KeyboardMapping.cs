using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Models;

internal enum StreamModifier { Ctrl, Cmd, Alt }

internal sealed record KeyboardMapping(
    bool SmartMatch = true,
    bool PassSystemShortcuts = true,
    StreamModifier Ctrl = StreamModifier.Ctrl,
    StreamModifier Cmd = StreamModifier.Cmd,
    StreamModifier Alt = StreamModifier.Alt)
{
    public ushort Map(ushort code, DevicePlatform target)
    {
        (StreamModifier Modifier, bool Right)? key = code switch
        {
            0x001D => (StreamModifier.Ctrl, false),
            0xE01D => (StreamModifier.Ctrl, true),
            0xE05B => (StreamModifier.Cmd, false),
            0xE05C => (StreamModifier.Cmd, true),
            0x0038 => (StreamModifier.Alt, false),
            0xE038 => (StreamModifier.Alt, true),
            _ => null,
        };
        if (key is not { } source) return code;

        var destination = SmartMatch
            ? (target, source.Modifier) switch
            {
                (DevicePlatform.Macos, StreamModifier.Ctrl) => StreamModifier.Cmd,
                (DevicePlatform.Macos, StreamModifier.Cmd) => StreamModifier.Ctrl,
                _ => source.Modifier,
            }
            : source.Modifier switch
            {
                StreamModifier.Ctrl => Ctrl,
                StreamModifier.Cmd => Cmd,
                _ => Alt,
            };
        return (destination, source.Right) switch
        {
            (StreamModifier.Ctrl, false) => 0x001D,
            (StreamModifier.Ctrl, true) => 0xE01D,
            (StreamModifier.Cmd, false) => 0xE05B,
            (StreamModifier.Cmd, true) => 0xE05C,
            (StreamModifier.Alt, false) => 0x0038,
            _ => 0xE038,
        };
    }

    public static byte Flag(ushort code) => code switch
    {
        0x002A or 0x0036 => 0x01,
        0x001D or 0xE01D => 0x02,
        0x0038 or 0xE038 => 0x04,
        0xE05B or 0xE05C => 0x08,
        _ => 0,
    };
}
