# KenFutRemote 高 ROI 单点工单池（Backlog）

> 规则：每次只取 1 张工单 → 写基线/回归测试 → 派 Codex 单点实现并删旧代码 → 运行 `python3 scripts/arch_guard.py` + 测试 → 独立审查 `git diff` → 独立 Commit 并更新本表状态。

| 工单 | 战役 | 优先级 | 问题证据（文件:行号） | 借鉴供体 | 验收标准与测试方法 | 状态 |
| --- | --- | --- | --- | --- | --- | --- |
| `T-001` | 战役 1 | P0 | `api.rs:28`, `ws_signal_client.rs`, `udp_channel.rs`, `embedded_cm.rs`, `cd-update.sh` | `minirtc`, `EasyTier`, `kfr-server` | Bootstrap 解析保存 `signal_ws_url`/`udp_relay_addr`/`stun_addr`/`access_code`，WS 长连接注册 USB/LAN/IPv6/STUN 候选，AEAD `KFRF/KFRU` 统一通道，修复同账号免密 `user_info.id` 与 CD 同步 `21118/udp` | 已完成（`e0130b8`） |
| `T-002` | 战役 1 | P0 | `video_service.rs:1442`, `io_loop.rs:266,369`, `session_ui.rs:100` | `minirtc/src/fec`, `sodium-remote` | KFR⇄KFR 视频帧切入 `UdpMediaChannel (UDP+RS-FEC+Pacer)`，删除硬编码 `"fec_recovery_rate": 0.0`，激活真实 `self.routes` | 已完成（`572c3bc`） |
| `T-003` | 战役 1 | P0 | `scrap/src/common/hwcodec.rs`、`VideoToolboxHardwareCodec.swift`、`sunshine_bitrate.rs`、`session_ui.rs` | `Sunshine/src/video.cpp`、`moonlight-qt` | 见 [运行时视频码率与路由上限](DAY1_ARCHITECTURE.md#a-底层性能与实测闭环缺口战役-1) | 已完成（Swift HEVC 4.85x；Rust H.264 4.71x / HEVC 6.71x；UDP 5% 丢包 FEC 恢复 1.00 且 TCP 0 帧；USB 500 Mbps 生效） |
| `T-004` | 战役 1 | P1 | `engine/kfr-rd-bridge/src/rpc.rs`、`engine/kfr-rd-bridge/src/tests/`、双端 Bridge、`scripts/arch_guard.py` | `AppFlowy` (Rust SSOT) | Rust 为本机身份提供 `formatted_id`，为设备列表提供 `formatted_id` 和 `display_name`。双端支持旧版响应并可读取 `effective_ceiling_mbps` 与 `ceiling_reason`。测试模块各少于 600 行，架构检查为 0 错误、0 警告 | 已实现 |
| `T-005` | 战役 2 | P1 | `SettingsSheetView.swift` / `SettingsView.cs` 网络页 + 双端质量弹窗 `StreamConnectionQualityPanel` | `FlClash`, `ClawTank` | 双端网络页放开单行 `kfr://...` 接入码一键同步；双端串流顶栏质量弹窗明确显示 `effective_ceiling_mbps`（钳制提示）与真实 `fec_recovery_rate` / 恢复包数 | 待执行 |
| `T-006` | 战役 3 | P0 | `apps/macos/.../MainSidebarView.swift:24-36` + `KenFutRemoteApp.swift:87-95` | `CodeEdit`, `Ice`, `SwiftUI-Agent-Skill` | 彻底根治 macOS 主窗口红黄绿交通灯骑在悬浮侧边栏圆角边框上的缺陷：改为贴边通高原生双栏布局，顶部红黄绿与右侧 52pt 顶栏严格同轴对齐，删除 `.ignoresSafeArea` 导致的边框穿插 | 待执行 |
| `T-007` | 战役 3 | P0 | `apps/macos/.../DeviceGridView.swift:146-186` + `DeviceDetailView.swift:93-120` | `localsend`, `FlClash`, `frontend-design` | 消除设备卡片重复「在线」标签；主标题显示清晰别名/主机名，副标题用等宽字体显示三位分节 ID（`104 397 098`），优化状态徽章与右键/高频直达层次 | 待执行 |
| `T-008` | 战役 3 | P1 | `apps/windows/MainWindow.xaml:96-120` + `apps/windows/Views/DeviceStageView.cs` + `MainWindow.xaml.cs` | `WinUI-Gallery`, `Files`, `localsend` | 物理删除 `MainWindow.xaml` 废弃的 `Visibility="Collapsed"` 旧容器及关联死代码；统一 Windows 设备卡片单「在线」徽章 + 三位分节 ID 层级；核对 `SetDragRectangles` 标题栏拖拽热区 | 待执行 |
| `T-009` | 收官 | P0 | 全仓交付验收与真机自启 | `superpowers/verification-before-completion` | 全量运行 `arch_guard.py` + Rust 全套件 + `web-admin` 构建 + `swift test` + `./scripts/build-macos.sh` 重编签名自启，生成 `docs/governance/DELIVERY_REPORT.md` | 待执行 |
