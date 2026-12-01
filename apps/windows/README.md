# KenFutRemote Windows Native Shell (WinUI 3 + Independent D3D11 DirectFlip Window)

Licensed under **AGPL-3.0-only**.

## Architecture Split (Why Two Window Technologies?)

1. **Main UI (`MainWindow.xaml`, WinUI 3 / Windows App SDK)**:
   - Handles device list, friend-shared devices (with permission & relay bandwidth quota badges), account sign-in, and streaming settings.
   - Delivers authentic Windows 11 Mica/Acrylic native desktop ergonomics without writing GUI in Rust.
2. **Active Streaming Window (`NativeStream/DirectFlipStreamWindow.cs`)**:
   - **Never renders high-FPS video inside the WinUI XAML compositor.**
   - Opens an independent Win32 `HWND` and hands it across the minimal C ABI (`kfr_stream.h`) to `kfr-core`'s D3D11 `DXGI_SWAP_EFFECT_FLIP_DISCARD` same-swapchain renderer (validated in `examples/d3d11-overlay/`), preserving DirectFlip / Independent Flip zero-composition latency at 60/120/144 FPS.

## Build (Windows 10/11)

Requires .NET 8 SDK + Windows App SDK + Rust MSVC toolchain for `kfr-core`:

```powershell
dotnet build apps/windows/KenFutRemote.WinUI.csproj -c Release -r win-x64
```
