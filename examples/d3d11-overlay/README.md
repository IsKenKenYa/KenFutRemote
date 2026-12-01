# D3D11 同屏渲染验证

Windows 10/11。Rust 和 SDL3 创建无边框全屏窗口，在事件线程用 `raw-window-handle` 取得 Win32 `HWND`，再通过 C ABI 交给 CMake 构建的 C 渲染层。C 在硬件 D3D11 上绘制一张动态测试纹理，再在同一个 DXGI `FLIP_DISCARD` backbuffer 内采样该纹理并合成 Overlay。程序只创建一个窗口和一条交换链。测试纹理用于单独验证呈现链路。

## Windows 构建与运行

安装 Rust MSVC 工具链、Visual Studio Build Tools 的「使用 C++ 的桌面开发」、Windows SDK 和 CMake 3.20+。SDL3 随 Cargo 从源码静态构建。项目根目录执行以下命令。

```powershell
cargo run --locked --release --manifest-path examples/d3d11-overlay/Cargo.toml
```

用 `O` 切换 Overlay，`Esc` 退出。控制台按两秒窗口输出成功的 `Present` 调用频率。`Present(1, 0)` 在当前显示刷新率下同步，交换链 waitable object 将最大帧延迟设为 1。

以下验收需要在 Windows 与目标显示器上执行。

## 60 Hz、144 Hz 和显示模式验收

1. 把 Windows 显示设置切至 60 Hz。启动 Demo，等频率稳定后在无其他窗口遮挡时分别记录 Overlay 开与关。用 PresentMon 采集 `kfr-d3d11-overlay.exe`，每种状态至少 10 秒。
2. 在同一个显示器切至 144 Hz 后重复。用 `PresentMode` 区分 Independent Flip、Hardware Composed Independent Flip 和 Composed Flip，并查看实际 displayed 帧而非只看控制台。固定刷新率下参考显示间隔约 16.67 ms 和 6.94 ms。对照同一显示模式下 Overlay 开关时的显示间隔、漏帧和呈现模式。
3. 在目标机器上以实际采集为准。能够提交 flip-model 帧是程序属性，DirectFlip / Independent Flip 的选择由 Windows、驱动、输出状态和遮挡共同决定。 [Microsoft DXGI flip model](https://learn.microsoft.com/windows/win32/direct3ddxgi/for-best-performance--use-dxgi-flip-model) · [PresentMon CSV 字段](https://github.com/GameTechDev/PresentMon/blob/main/README-ConsoleApplication.md)
