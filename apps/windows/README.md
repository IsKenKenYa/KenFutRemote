# KenFutRemote Windows Native Shell (WinUI 3 + Independent D3D11 DirectFlip Window)

Licensed under **AGPL-3.0-only**.

## Windows 客户端

WinUI 3 通过 `kfr_rd_bridge.dll` 管理 RustDesk 设备、账号、网络配置与远程会话。远程画面使用 D3D11 共享纹理。本机画面自测使用 DXGI 采集，与嵌入窗口和独立 DirectFlip 窗口共用 `D3D11VideoSurface`。

无人值守密码可在「设置 → 安全」查看状态和设置。主窗口顶部显示连接请求和正在控制本机的设备，可接受、拒绝或立即断开。文件传输与远程终端可从远端设备页面或串流工具栏打开，各自建立经过验证的远端会话。

在串流窗口点击右边缘把手或工具栏的「连接质量」，可查看连接状态、路径、延迟、帧率、码率、编码和分辨率。本机预览显示采集数据，往返延迟和网络码率以 `—` 表示。

## Build (Windows 10/11)

使用 .NET 10 SDK 和 Windows App SDK。将与应用架构一致的 ABI 1 bridge 放在可执行文件同级，或在构建时传入 DLL 的路径。

固定密码、入站连接管理、会话双重验证、文件传输和终端需要包含对应 RPC、事件和 C ABI 导出的 DLL。

```powershell
dotnet build apps/windows/KenFutRemote.WinUI.csproj -c Release -r win-x64 -p:KfrRdBridgePath=C:\build\kfr_rd_bridge.dll
```
