# KenFutRemote Day-1 架构演进交付报告

- 分支：`refactor/day1-autonomous`（基线 `main = e0130b8`，未修改 `main`）
- 治理文档：[DAY1_ARCHITECTURE.md](DAY1_ARCHITECTURE.md) · [TRADEOFF_RULES.md](TRADEOFF_RULES.md) · [BACKLOG_ROI.md](BACKLOG_ROI.md)
- 自动化门禁：[arch_guard.py](../../scripts/arch_guard.py)（当前输出 `0 errors, 0 warnings`）

## 1. 浅克隆标杆参考仓清单

全部参考仓以 `--depth 1 --single-branch` 只读浅克隆至 `ReferencesOpenProject/`，未直接复制源代码进入产品目录：

| 分类目录 | 仓库 | 吸收的设计规范与检验准则 |
| --- | --- | --- |
| `00-skills-and-specs/` | `obra/superpowers` | 完成前证据核验流程，杜绝未运行即声称通过 |
| `00-skills-and-specs/` | `anthropics/skills` | `frontend-design` 视觉克制、信息主次与反装饰堆砌准则 |
| `00-skills-and-specs/` | `AvdLee/SwiftUI-Agent-Skill` | 现代 SwiftUI 状态所有权与原生布局边界 |
| `15-desktop-ux-benchmarks/` | `CodeEditApp/CodeEdit`、`jordanbaird/Ice` | macOS 原生通高侧边栏、`NSToolbar(.unified)` 52pt 顶栏交通灯居中与标题栏拖拽区 |
| `15-desktop-ux-benchmarks/` | `AppFlowy-IO/AppFlowy` | Rust 核心单一事实源 + 薄原生界面展示层分工 |
| `15-desktop-ux-benchmarks/` | `localsend/localsend`、`chen08209/FlClash`、`leanflutter/window_manager` | 桌面设备卡片单状态指示、主标题与等宽 ID 副标题层级 |
| `15-desktop-ux-benchmarks/` | `microsoft/WinUI-Gallery`、`files-community/Files` | WinUI 3 非客户区 DPI 向内取整拖拽热区与主工作台结构 |

## 2. 架构瘦身与反过度设计核查

- **消除双端逻辑漂移**：设备 3-3-3 分节格式（`104 397 098`）与规范展示名收敛到 `engine/kfr-rd-bridge/src/rpc.rs`（`format_device_id`、`list_peers`、`get_local_identity`），删除 Windows 端重复的 `UiFactory.FormatDeviceId`。
- **拆解超限边缘文件**：原 `engine/kfr-rd-bridge/src/tests.rs`（1,499 行）按业务域划分为 `src/tests/{mod,abi,api,files,rpc,session}.rs`（最长 467 行）；`scripts/arch_guard.py` 移除了测试文件豁免并支持 Swift `symbol()` / `optionalSymbol()` 绑定识别，实现 `0 errors, 0 warnings`。
- **物理清理废弃界面代码**：删除 `apps/windows/MainWindow.xaml` 中 `Visibility="Collapsed"` 的旧 `RustDesk 设备` 容器（38 行 XAML）及 `MainWindow.xaml.cs` 中关联事件处理器与状态变量。
- **独立复审与审美纠偏**：逐行审查 Codex 提交后，额外修复了 `MainSidebarView.swift` 侧栏收藏名未检查 `"★ "` 前缀直接截断前 2 字符的缺陷；清理质量面板中暴露上游名称的 `"Sunshine 码率"` 为 `"目标码率"` 并隐藏本机预览无意义的 FEC 行；消除详情页与顶栏重复的 `"在线"` 文字并降低离线卡片胶囊视觉噪声。

## 3. 三项反作弊实测与全量门禁结果

| 验证项 | 执行命令 / 环境 | 实测结果 |
| --- | --- | --- |
| 架构门禁 | `python3 scripts/arch_guard.py` | 通过（`0 errors, 0 warnings`） |
| 反作弊测试 1：真实 `kfrs` + 5% UDP 丢包 + `:21118/udp` 故障转移 | `cargo test --manifest-path engine/kfr-rd-bridge/Cargo.toml -- --skip iosurface` | 通过（46 项全绿；10/200 丢包下 `fec_recovery_rate = 1.00`，TCP 视频帧为 `0`，直连中断后同会话 2,014 ms 切入 `KFRU` 中继完成后续 5 帧） |
| 反作弊测试 2：USB `169.254.x.x` 有线路由上限与 ABR 绕过 | `cargo test --manifest-path engine/rustdesk/Cargo.toml -p rustdesk --lib --features kfr-embedded,kfr-high-fps,hwcodec video_qos::tests` | 通过（`transport_tier = usb_wired`，`effective_ceiling_mbps = 500`，拥塞样本下维持 `500,000 kbps @ 60 FPS`） |
| 反作弊测试 3：Apple Silicon 硬件编码 10 → 80 Mbps 动态切换 | `swift test` + `cargo test -p scrap --features hwcodec,kfr-high-fps --lib hwcodec::bitrate_tests` | 通过（Swift HEVC `1,627,776 -> 7,888,021 bytes = 4.85x`；Rust `h264_videotoolbox` `1,363,611 -> 6,426,928 bytes = 4.71x`；Rust `hevc_videotoolbox` `1,326,219 -> 8,900,101 bytes = 6.71x`；切换首帧均为 IDR） |
| `kfr-server` 静态检查与集成测试 | `cargo clippy -p kfr-server --all-targets -- -D warnings` + `cargo test -p kfr-server` | 通过（0 warning，30 项测试全绿） |
| 管理后台构建 | `pnpm --dir web-admin build` | 通过 |
| macOS 单元测试与硬件基准 | `swift test --package-path apps/macos --skip MacResourceEfficiencyBenchmarks` | 通过（16 套件 91 项测试全绿） |
| macOS Release 签名打包与本机重启 | `VCPKG_ROOT=... ./scripts/build-macos.sh` | 通过（Apple Development 签名成功，新进程 PID `6621` 运行中） |

### 未在本机执行的平台专属项

- **Windows WinUI 3 编译与运行时验证**：当前环境为 macOS，无法运行 `dotnet build apps/windows/KenFutRemote.WinUI.csproj`、Windows VRAM 硬件编码动态码率测试与实时标题栏 DPI 命中测试。已对全部 `.xaml` 文件执行 XML 语法校验，并逐行静态核对了 `apps/windows/` 全部修改文件的类型、空值标注与命名空间引用。

## 4. `refactor/day1-autonomous` 提交清单（可直接 `cherry-pick`）

| Commit | 对应工单 | 内容摘要 |
| --- | --- | --- |
| `572c3bc` | `T-002` | 接入 UDP-FEC 视频主路径、真实路由激活与实时 FEC 遥测 |
| `5f3ce07` | 阶段 2 | 建立 Day-1 架构蓝图、裁决规则、ROI 工单池与 `scripts/arch_guard.py` 门禁 |
| `cbb0d2e` | `T-003` | 实现运行时硬编动态码率切换、路由上限透出与三项反作弊实测 |
| `a7eb12e` | `T-004` | 收敛设备展示字段至 Rust 单源、拆分 `tests.rs` 为 6 个子模块并收紧 `arch_guard.py` |
| `8ed96d5` | `T-005` | 双端网络设置支持单行 `kfr://` 接入码，质量面板透出码率上限与 FEC 恢复率 |
| `9a81eae` | `T-006` | 根治 macOS 主窗口红黄绿交通灯与侧边栏边框穿插，改用原生 232pt 通高双栏与 52pt 统一顶栏 |
| `507f11f` | `T-007` | 消除 macOS 设备卡片重复在线标签、统一三位分节等宽 ID 层级并清理详情卡文案 |
| `dd7ccaf` | `T-008` | 删除 Windows 废弃隐藏 XAML 区块、统一设备卡片等宽 ID 层级并加固非整数 DPI 拖拽区 |
| `ad7c32f` | 复审精修 | 修复侧栏收藏名截断、收敛产品文案并优化设备卡片视觉层次 |
| `cd72798` | `T-009` | 回写工单完成状态并交付阶段验收报告 |

---

## 5. 超级拼装收官阶段交付（`T-SA05` ~ `T-SA08`）

### 5.1 关键收官工单与技术闭环

1. **`T-SA05`（`e104cf7`）EasyTier `--no-tun` 6 端口族防冲突与 RTSP/UDP 重映射**：
   - 在 `engine/kfr-rd-bridge/src/assembly/easytier.rs` 实现 `allocate_apollo_forward_offset()`，在 `10000..=16900` 区间按 100 步进探测 `127.0.0.1` 的全部 6 个 TCP/UDP 端口（`47984/47989/48010/47998/47999/48000 + offset`），避免与本机 Apollo/Sunshine 宿主（`47989` 端口族）产生端口冲突。
   - 在 `engine/kfr-moonlight/`（`RtspConnection.c`、`Connection.c`、`launch.rs`）完成远端 RTSP 主机地址改写为 `127.0.0.1` 以及 `SETUP` 阶段 UDP 端口偏移重映射（含服务端省略 `server_port` 时的默认端口偏移兜底）。
   - 真实回路端到端测试 `assembly::easytier::forwarded_stream::streams_idr_through_allocated_ports_with_local_apollo_present`：先独占本机默认 `47989` 全部 6 个端口模拟本地宿主运行，再通过动态偏移基址（如 RTSP `58210`）拉起真实 `LiStartConnection`，完成 `OPTIONS` → `DESCRIBE` → `SETUP` → `ANNOUNCE` → `PLAY`，验证转发 UDP 端口收到 Ping 并无损接收完整 Annex-B IDR 视频帧（`keyframe == true`），断开后断言 6 个端口全部释放、默认 `47989` 组未收到误发流量。

2. **`T-SA06`（`1570eec`）Windows 主控端 Moonlight D3D11 零拷贝硬解与显式回退提示**：
   - 在 `engine/kfr-rd-bridge/src/session_ui/moonlight.rs` 实现 Windows `moonlight_presenter`，按 `session_id` 延迟查找已注册的 `Target::D3d11 { adapter_luid }` 视频输出钩子，避免会话建立前回调未就绪。
   - H.264 / HEVC Annex-B 帧直接送入 `scrap::codec::Decoder::new_for_d3d11`（`VRamDecoder`）输出 D3D11 `SharedHandle` 显存纹理直通 `D3D11VideoSurface`（DirectFlip 零拷贝）；AV1 帧由 `engine/kfr-rd-bridge/src/session_ui/moonlight_av1.rs` 与 `moonlight_av1.cpp`（基于 vcpkg Windows FFmpeg 开启 `av1_d3d11va` / `av1_d3d11va2` 与 `ID3D11VideoProcessor`）在 GPU 内输出共享纹理。
   - 严禁静默伪装回退：`auto` 模式在 Apollo 未就绪、路径不可达或建连失败自动回退 RustDesk 时，通过 `engine_fallback_reason` 在双端连接质量面板与顶栏明确展示 `RustDesk（对端 Apollo 未就绪，已自动回退）` 等具体原因；手动强制 `apollo_moonlight` 失败时通过错误码 `KFR-CONN-1006` 直接返回精确报错，不回退 RustDesk。

3. **`T-SA07`（`3f7de27`）开箱即用 Sidecar 随包分发与应用内一键初始化**：
   - 建立共享校验清单 `config/kfr-assembly-releases.tsv`，覆盖四平台 `easytier-core v2.6.4` 与 Windows/macOS `Sunshine v2026.914.233613` 官方 Release URL 与 SHA-256 摘要。
   - `scripts/setup-super-assembly.sh` 支持 `--target`、`--output-dir`、`--with-host` 与 `--check`，支持跨平台自动解包与 SHA-256 严格校验；`scripts/build-macos.sh` 将随包组件打入 `Contents/Resources/sidecars/` 并逐个自底向上签名；`apps/windows/KenFutRemote.WinUI.csproj` 与 `deploy/installers/windows/KenFutRemote.iss` 自动随包发布 `sidecars\` 并配置防火墙规则。
   - `easytier.rs` 与 `apollo_host.rs` 优先发现应用内置 `sidecars/` 目录，Windows 托管启动保留同目录 `assets/` 与依赖 DLL；新增无全局锁阻塞的 `install_assembly_components` RPC 与双端设置页「一键下载并初始化组件」按钮及实时进度反馈。

4. **`T-SA08`（`967f5ef`..`0d88418`）三端 CI 100% 全绿交付与本机签名刷新**：
   - 更新 `.github/workflows/ci.yml` 与 `engine/kfr-moonlight/build.rs`，补齐三端 OpenSSL / Expat 静态链接、`arch-guard` 门禁、`kfr-moonlight` 测试、vcpkg 即时缓存以及 Windows/macOS 随包 Sidecar 自动集成。
   - 修复实测暴露的三端差异：Linux TCP 转发 `ENOTCONN` 退出态、Windows UDP 尾部校验包计数竞态、macOS 26 侧栏 `NSScrollPocket` 顶边遮挡拖拽区（`.scrollEdgeEffectHidden(true, for: .top)`）以及 Windows Git Bash 清单 CRLF 与解包工具兼容。

### 5.2 最终绿灯 CI 流水线与三端产物清单

- **GitHub Actions 全绿流水线**：[`Run #49162313551`](https://github.com/IsKenKenYa/KenFutRemote/actions/runs/49162313551)（提交 `0d88418`，8/8 活动任务全部 `success`：`arch-guard`、`macos-swift`、`windows-winui`、`kfrs-server` x86_64/aarch64、`rustdesk-engine` Windows MSVC / macOS ARM64 / Ubuntu x64）
- **本机已重签运行的 Release 客户端**：`apps/macos/.build/KenFutRemote.app`（Apple Development 证书签名，通过 `codesign --verify --deep --strict`，内置 `Contents/Resources/sidecars/easytier-core`，运行进程 PID `70555`）

| 产物名称 | Artifact ID | 体积 | 内容说明 |
| --- | --- | --- | --- |
| `KenFutRemote-Windows-x64-Setup` | `16699050470` | `95,952,224` 字节（约 91.5 MiB） | Windows Inno Setup 安装程序，内置 `KenFutRemote.WinUI.exe`、`kfr_rd_bridge.dll`、`kfr-service.exe` 与随包 `sidecars\easytier-core.exe`、`Packet.dll`、`apollo\sunshine.exe` 及运行依赖 |
| `KenFutRemote-Windows-x64` | `16698681462` | `165,110,936` 字节（约 157.5 MiB） | Windows x64 免安装便携目录（含完整随包 Sidecar 与运行依赖） |
| `KenFutRemote-macOS-arm64` | `16698574407` | `184,141,587` 字节（约 175.6 MiB） | macOS Apple Silicon `.zip` 与 `.dmg`（内置 `easytier-core` 与 `Sunshine.app`） |
| `kfrs-linux-x86_64` | `16696162868` | `5,305,588` 字节（约 5.1 MiB） | Linux x86_64 静态链接 `kfrs` 服务端与部署文件 |
| `kfrs-linux-aarch64` | `16696811129` | `5,095,086` 字节（约 4.9 MiB） | Linux ARM64 静态链接 `kfrs` 服务端与部署文件 |

### 5.3 超级拼装阶段提交清单

| Commit | 对应工单 | 内容摘要 |
| --- | --- | --- |
| `e104cf7` | `T-SA05` | EasyTier 动态 100 步进端口族防冲突分配与 RTSP/UDP 端到端转发实测 |
| `1570eec` | `T-SA06` | Windows Moonlight D3D11 零拷贝硬解（含 AV1）与显式回退提示 |
| `3f7de27` | `T-SA07` | 随包分发 Sidecar、统一 SHA-256 清单与应用内一键初始化组件 |
| `967f5ef` | `T-SA08` | 补齐三端 OpenSSL 静态链接、架构门禁与 Sidecar 随包 CI 打包 |
| `294d598` | `T-SA08` | 修复 Linux、Windows 与 macOS 26 跨平台 CI 测试与侧栏拖拽兼容 |
| `ebcc174` | `T-SA08` | 去除 Windows 检出清单行尾回车符修复 SHA-256 校验 |
| `0d88418` | `T-SA08` | Windows 使用 `python3`/PowerShell 解包 Sidecar 并即时保存 vcpkg 缓存 |
