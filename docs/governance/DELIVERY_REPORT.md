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
| `T-009`（本提交） | `T-009` | 回写工单完成状态并交付验收报告 |
