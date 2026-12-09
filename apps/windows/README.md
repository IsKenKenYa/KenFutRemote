# KenFutRemote Windows Native Shell (WinUI 3 + Independent D3D11 DirectFlip Window)

Licensed under **AGPL-3.0-only**.

## Windows 客户端

WinUI 3 负责设备列表、RustDesk 账号与网络设置。远程会话通过 `kfr_rd_bridge.dll` 接收 D3D11 共享纹理，嵌入窗口和独立 DirectFlip 窗口共用 `D3D11VideoSurface`。已有局域网配对与本机预览使用 `kfr_core.dll`。

## Build (Windows 10/11)

使用 .NET 10 SDK 和 Windows App SDK。将与应用架构一致的 ABI 1 bridge 放在可执行文件同级，或在构建时传入 DLL 的路径。

```powershell
dotnet build apps/windows/KenFutRemote.WinUI.csproj -c Release -r win-x64 -p:KfrRdBridgePath=C:\build\kfr_rd_bridge.dll
```
