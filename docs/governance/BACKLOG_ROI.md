# KenFutRemote 高 ROI 单点工单池（Backlog）

> 规则：每次只取 1 张工单 → 写基线/回归测试 → 派 Codex 单点实现并删旧代码 → 运行 `python3 scripts/arch_guard.py` + 测试 → 独立审查 `git diff` → 独立 Commit 并更新本表状态。

| 工单 | 战役 | 优先级 | 问题证据（文件:行号） | 借鉴供体 | 验收标准与测试方法 | 状态 |
| --- | --- | --- | --- | --- | --- | --- |
| `T-001` | 战役 1 | P0 | `api.rs:28`, `ws_signal_client.rs`, `udp_channel.rs`, `embedded_cm.rs`, `cd-update.sh` | `minirtc`, `EasyTier`, `kfr-server` | Bootstrap 解析保存 `signal_ws_url`/`udp_relay_addr`/`stun_addr`/`access_code`，WS 长连接注册 USB/LAN/IPv6/STUN 候选，AEAD `KFRF/KFRU` 统一通道，修复同账号免密 `user_info.id` 与 CD 同步 `21118/udp` | 已完成（`e0130b8`） |
| `T-002` | 战役 1 | P0 | `video_service.rs:1442`, `io_loop.rs:266,369`, `session_ui.rs:100` | `minirtc/src/fec`, `sodium-remote` | KFR⇄KFR 视频帧切入 `UdpMediaChannel (UDP+RS-FEC+Pacer)`，删除硬编码 `"fec_recovery_rate": 0.0`，激活真实 `self.routes` | 已完成（`572c3bc`） |
| `T-003` | 战役 1 | P0 | `scrap/src/common/hwcodec.rs:183`, `VideoToolboxHardwareCodec.swift:243`, `sunshine_bitrate.rs:60`, `session_ui.rs:84` | `Sunshine/src/video.cpp`, `moonlight-qt` | 打通 macOS VideoToolbox（`VTSessionSetProperty` / 无缝重配 IDR）与 Windows VRAM 运行期动态改码率；手动码率无丢包不打折；遥测输出 `effective_ceiling_mbps`；通过 3 项反作弊测试（5%丢包 TCP==0 + FEC>0 + KFRU 中继切换；USB 169.254.x.x 500Mbps + ABR 绕过；60 帧高熵噪点 10→80 Mbps 字节 >=4x） | 待执行 |
| `T-004` | 战役 1 | P1 | `engine/kfr-rd-bridge/src/rpc.rs` + `tests.rs` (1424 LOC) + `apps/macos` / `apps/windows` 多处重复 `FormatDeviceId` | `AppFlowy` (Rust SSOT) | 将设备规范展示名、`formatted_id`（`104 397 098`）与 `effective_ceiling_mbps` 收敛进 Rust RPC 返回字段；拆分逼近 1,500 行上限的 `tests.rs` 为模块化测试文件 | 待执行 |
| `T-005` | 战役 2 | P1 | `SettingsSheetView.swift` / `SettingsView.cs` 网络页 + 双端质量弹窗 `StreamConnectionQualityPanel` | `FlClash`, `ClawTank` | 双端网络页放开单行 `kfr://...` 接入码一键同步；双端串流顶栏质量弹窗明确显示 `effective_ceiling_mbps`（钳制提示）与真实 `fec_recovery_rate` / 恢复包数 | 待执行 |
| `T-006` | 战役 3 | P0 | `apps/macos/.../MainSidebarView.swift:24-36` + `KenFutRemoteApp.swift:87-95` | `CodeEdit`, `Ice`, `SwiftUI-Agent-Skill` | 彻底根治 macOS 主窗口红黄绿交通灯骑在悬浮侧边栏圆角边框上的缺陷：改为贴边通高原生双栏布局，顶部红黄绿与右侧 52pt 顶栏严格同轴对齐，删除 `.ignoresSafeArea` 导致的边框穿插 | 待执行 |
| `T-007` | 战役 3 | P0 | `apps/macos/.../DeviceGridView.swift:146-186` + `DeviceDetailView.swift:93-120` | `localsend`, `FlClash`, `frontend-design` | 消除设备卡片重复「在线」标签；主标题显示清晰别名/主机名，副标题用等宽字体显示三位分节 ID（`104 397 098`），优化状态徽章与右键/高频直达层次 | 待执行 |
| `T-008` | 战役 3 | P1 | `apps/windows/MainWindow.xaml:96-120` + `apps/windows/Views/DeviceStageView.cs` + `MainWindow.xaml.cs` | `WinUI-Gallery`, `Files`, `localsend` | 物理删除 `MainWindow.xaml` 废弃的 `Visibility="Collapsed"` 旧容器及关联死代码；统一 Windows 设备卡片单「在线」徽章 + 三位分节 ID 层级；核对 `SetDragRectangles` 标题栏拖拽热区 | 待执行 |
| `T-009` | 收官 | P0 | 全仓交付验收与真机自启 | `superpowers/verification-before-completion` | 全量运行 `arch_guard.py` + Rust 全套件 + `web-admin` 构建 + `swift test` + `./scripts/build-macos.sh` 重编签名自启，生成 `docs/governance/DELIVERY_REPORT.md` | 待执行 |
