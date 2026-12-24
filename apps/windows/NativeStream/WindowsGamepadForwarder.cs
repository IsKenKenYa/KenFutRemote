// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 原生 Windows XInput 手柄轮询转发与震动回传（xinput1_4.dll）。
// 无手柄接入时以 1500ms 低频探测；检测到手柄且处于控制模式时切换为 8ms (~125Hz) 轮询。

using System.Diagnostics;
using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.NativeStream;

internal sealed class WindowsGamepadForwarder : IDisposable
{
    private const uint ErrorSuccess = 0;
    private const uint ErrorDeviceNotConnected = 1167;
    private const int MaxControllers = 4;
    private const int IdlePollIntervalMs = 1500;
    private const int ActivePollIntervalMs = 8;

    private readonly record struct GamepadSnapshot(
        ushort ActiveMask,
        uint ButtonFlags,
        byte LeftTrigger,
        byte RightTrigger,
        short LeftX,
        short LeftY,
        short RightX,
        short RightY);

    private readonly KfrRdBridgeClient _bridge;
    private readonly object _gate = new();
    private CancellationTokenSource? _cts;
    private Task _pollTask = Task.CompletedTask;
    private ulong _activeSession;
    private ulong _unsupportedSession;
    private volatile bool _dllUnavailable;
    private bool _disposed;

    internal WindowsGamepadForwarder(KfrRdBridgeClient bridge)
    {
        _bridge = bridge;
    }

    internal void Start(ulong sessionHandle)
    {
        if (sessionHandle == 0 || _dllUnavailable) return;
        lock (_gate)
        {
            if (_disposed || _dllUnavailable || sessionHandle == _unsupportedSession) return;
            if (_activeSession == sessionHandle && _cts is not null) return;
            _cts?.Cancel();
            var cts = new CancellationTokenSource();
            _cts = cts;
            _activeSession = sessionHandle;
            Task previousTask = _pollTask;
            _pollTask = Task.Run(() => PollLoopAsync(previousTask, sessionHandle, cts));
        }
    }

    internal void Stop()
    {
        lock (_gate)
        {
            _activeSession = 0;
            _cts?.Cancel();
            _cts = null;
        }
    }

    internal Task StopAsync()
    {
        Task pending;
        lock (_gate)
        {
            _activeSession = 0;
            _cts?.Cancel();
            _cts = null;
            pending = _pollTask;
        }
        return pending;
    }

    internal void SetRumble(ushort controllerNumber, ushort lowMotor, ushort highMotor)
    {
        if (_dllUnavailable || controllerNumber >= MaxControllers) return;
        ulong active;
        lock (_gate)
        {
            if (_disposed) return;
            active = _activeSession;
        }
        if (active == 0) return;
        TrySetVibration(controllerNumber, lowMotor, highMotor);
    }

    public void Dispose()
    {
        lock (_gate)
        {
            if (_disposed) return;
            _disposed = true;
            _activeSession = 0;
            _cts?.Cancel();
            _cts = null;
        }
    }

    private async Task PollLoopAsync(Task previousTask, ulong sessionHandle, CancellationTokenSource cts)
    {
        try
        {
            await previousTask.ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            Trace.TraceWarning($"等待上一轮手柄转发退出失败：{ex.Message}");
        }

        CancellationToken token = cts.Token;
        bool[] connected = new bool[MaxControllers];
        bool[] nextConnected = new bool[MaxControllers];
        bool[] hasSent = new bool[MaxControllers];
        GamepadSnapshot[] lastSent = new GamepadSnapshot[MaxControllers];
        XINPUT_STATE[] states = new XINPUT_STATE[MaxControllers];
        ushort currentActiveMask = 0;
        bool sessionUnsupported = false;

        try
        {
            while (!token.IsCancellationRequested && !_dllUnavailable && !sessionUnsupported)
            {
                ushort nextActiveMask = 0;
                for (uint slot = 0; slot < MaxControllers; slot++)
                {
                    if (!TryGetState(slot, out states[slot], out bool present))
                    {
                        break;
                    }
                    nextConnected[slot] = present;
                    if (present) nextActiveMask |= (ushort)(1u << (int)slot);
                }

                if (_dllUnavailable) break;

                // 拔出手柄时立即发送一次全零释放帧，防止远端按键卡住。
                for (uint slot = 0; slot < MaxControllers; slot++)
                {
                    if (connected[slot] && !nextConnected[slot])
                    {
                        hasSent[slot] = false;
                        if (!TrySendGamepad(sessionHandle, (byte)slot, nextActiveMask, 0, 0, 0, 0, 0, 0, 0))
                        {
                            sessionUnsupported = true;
                            break;
                        }
                    }
                }
                if (sessionUnsupported) break;

                bool maskChanged = nextActiveMask != currentActiveMask;
                for (uint slot = 0; slot < MaxControllers; slot++)
                {
                    if (!nextConnected[slot]) continue;
                    ref readonly var pad = ref states[slot].Gamepad;
                    var snapshot = new GamepadSnapshot(
                        nextActiveMask,
                        pad.wButtons,
                        pad.bLeftTrigger,
                        pad.bRightTrigger,
                        pad.sThumbLX,
                        pad.sThumbLY,
                        pad.sThumbRX,
                        pad.sThumbRY);

                    if (!hasSent[slot] || maskChanged || snapshot != lastSent[slot])
                    {
                        if (!TrySendGamepad(
                                sessionHandle,
                                (byte)slot,
                                snapshot.ActiveMask,
                                snapshot.ButtonFlags,
                                snapshot.LeftTrigger,
                                snapshot.RightTrigger,
                                snapshot.LeftX,
                                snapshot.LeftY,
                                snapshot.RightX,
                                snapshot.RightY))
                        {
                            sessionUnsupported = true;
                            break;
                        }
                        lastSent[slot] = snapshot;
                        hasSent[slot] = true;
                    }
                }

                for (int slot = 0; slot < MaxControllers; slot++)
                    connected[slot] = nextConnected[slot];
                currentActiveMask = nextActiveMask;

                if (sessionUnsupported) break;

                int delayMs = currentActiveMask != 0 ? ActivePollIntervalMs : IdlePollIntervalMs;
                try
                {
                    await Task.Delay(delayMs, token).ConfigureAwait(false);
                }
                catch (OperationCanceledException)
                {
                    break;
                }
            }
        }
        finally
        {
            // 停止转发或断开时归零震动电机，并向远端释放仍处于按下状态的手柄输入。
            for (uint slot = 0; slot < MaxControllers; slot++)
            {
                if (!connected[slot]) continue;
                if (!_dllUnavailable) TrySetVibration(slot, 0, 0);
                if (!sessionUnsupported && hasSent[slot])
                {
                    TrySendGamepad(sessionHandle, (byte)slot, 0, 0, 0, 0, 0, 0, 0, 0);
                }
            }

            lock (_gate)
            {
                if (sessionUnsupported) _unsupportedSession = sessionHandle;
                if (ReferenceEquals(_cts, cts)) _cts = null;
                if (_activeSession == sessionHandle) _activeSession = 0;
            }
            cts.Dispose();
        }
    }

    private bool TryGetState(uint slot, out XINPUT_STATE state, out bool connected)
    {
        state = default;
        connected = false;
        try
        {
            uint result = XInputGetState(slot, out state);
            if (result == ErrorSuccess)
            {
                connected = true;
                return true;
            }
            if (result != ErrorDeviceNotConnected)
            {
                Trace.TraceWarning($"XInputGetState 失败（slot={slot}, code={result}）。");
            }
            return true;
        }
        catch (Exception ex) when (ex is DllNotFoundException or EntryPointNotFoundException)
        {
            _dllUnavailable = true;
            return false;
        }
    }

    private bool TrySendGamepad(
        ulong sessionHandle,
        byte controllerNumber,
        ushort activeMask,
        uint buttonFlags,
        byte leftTrigger,
        byte rightTrigger,
        short leftX,
        short leftY,
        short rightX,
        short rightY)
    {
        try
        {
            _bridge.SendGamepadEvent(
                sessionHandle,
                controllerNumber,
                activeMask,
                buttonFlags,
                leftTrigger,
                rightTrigger,
                leftX,
                leftY,
                rightX,
                rightY);
            return true;
        }
        catch (KfrRdBridgeException)
        {
            // 普通兼容模式会话不支持手柄透传或会话已断开，本会话自动停止轮询。
            return false;
        }
    }

    private void TrySetVibration(uint controllerNumber, ushort lowMotor, ushort highMotor)
    {
        if (_dllUnavailable || controllerNumber >= MaxControllers) return;
        try
        {
            var vibration = new XINPUT_VIBRATION
            {
                wLeftMotorSpeed = lowMotor,
                wRightMotorSpeed = highMotor,
            };
            uint result = XInputSetState(controllerNumber, ref vibration);
            if (result != ErrorSuccess && result != ErrorDeviceNotConnected)
            {
                Trace.TraceWarning($"XInputSetState 失败（slot={controllerNumber}, code={result}）。");
            }
        }
        catch (Exception ex) when (ex is DllNotFoundException or EntryPointNotFoundException)
        {
            _dllUnavailable = true;
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct XINPUT_GAMEPAD
    {
        public ushort wButtons;
        public byte bLeftTrigger;
        public byte bRightTrigger;
        public short sThumbLX;
        public short sThumbLY;
        public short sThumbRX;
        public short sThumbRY;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct XINPUT_STATE
    {
        public uint dwPacketNumber;
        public XINPUT_GAMEPAD Gamepad;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct XINPUT_VIBRATION
    {
        public ushort wLeftMotorSpeed;
        public ushort wRightMotorSpeed;
    }

    [DllImport("xinput1_4.dll", ExactSpelling = true)]
    private static extern uint XInputGetState(uint dwUserIndex, out XINPUT_STATE pState);

    [DllImport("xinput1_4.dll", ExactSpelling = true)]
    private static extern uint XInputSetState(uint dwUserIndex, ref XINPUT_VIBRATION pVibration);
}
