# KenFutRemote Windows Native Shell (WinUI 3 + Independent D3D11 DirectFlip Window)

Licensed under **AGPL-3.0-only**.

## Windows 客户端

WinUI 3 负责主界面（设备管理、账号、远程协助、设置）、文件传输窗口、远程终端窗口以及鉴权与错误弹窗。远程画面与本机画面预览统一运行在独立的纯 Win32 `HWND` 窗口（`DirectFlipStreamWindow`）上，直接绑定 `D3D11VideoSurface`（`FLIP_DISCARD` + `ALLOW_TEARING`）并通过原生 `WM_SETCURSOR` 显示远端硬件光标。

无人值守密码可在「设置 → 安全」查看状态和设置。主窗口顶部显示连接请求和正在控制本机的设备，可接受、拒绝或立即断开。文件传输与远程终端可从远端设备页面或远控窗口顶部原生控制条打开，各自建立经过验证的远端会话。

鼠标移至远控窗口顶边或按 `Ctrl+Alt+Shift+H` 可唤出顶部极简原生控制条，查看路径、编码、分辨率、帧率、延迟、码率与 FEC 信息，并切换显示器、帧率、码率、传输协议、隐私屏、静音、组合键与全屏；空闲后控制条自动隐藏以保持 DirectFlip 无遮挡。

## Build (Windows 10/11)

使用 .NET 10 SDK 和 Windows App SDK。将与应用架构一致的 ABI 1 bridge 放在可执行文件同级，或在构建时传入 DLL 的路径。

固定密码、入站连接管理、会话双重验证、文件传输和终端需要包含对应 RPC、事件和 C ABI 导出的 DLL。

```powershell
dotnet build apps/windows/KenFutRemote.WinUI.csproj -c Release -r win-x64 -p:KfrRdBridgePath=C:\build\kfr_rd_bridge.dll
```
