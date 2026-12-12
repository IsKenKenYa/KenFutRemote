# KenFutRemote Day-1 理想架构蓝图与全仓取证报告

> 基线分支：`refactor/day1-autonomous`（起自 `e0130b8` + `572c3bc`）
> 核心方法：假设今天是产品诞生的第一天，但已知全部真实需求（同城/跨网极速打洞、福州⇄广州无队头阻塞高刷高码率串流、USB 有线直通、兼容标准 RustDesk 节点、macOS ⇄ Windows 全天候写代码级操控、现代单地址 `kfrs + web-admin` 控制面）。

---

## 1. 目标模块依赖图（Deep Modules + Thin Native Shells）

```mermaid
flowchart TD
    subgraph NativeShells["薄原生视图壳（纯渲染 + 系统输入采集，零重复业务）"]
        MAC["apps/macos (SwiftUI + AppKit + MetalStreamView + SwiftTerm)"]
        WIN["apps/windows (WinUI 3 + D3D11VideoSurface + DirectFlip + VtTerminal)"]
    end

    subgraph RustCore["深 Rust 核心（Single Source of Truth）"]
        ABI["engine/kfr-rd-bridge/include/kfr_rd_bridge.h (24 C ABI)"]
        BRIDGE["engine/kfr-rd-bridge (RPC / 配置热同步 / 多协议选路 / UDP-FEC / WS打洞 / 诊断)"]
        RD["engine/rustdesk (Session 0 采集 / 硬件编码 / 可靠控制流 / 剪贴板 / 文件 / 终端)"]
    end

    subgraph ControlPlane["现代单二进制服务端与后台"]
        KFRS["crates/kfr-server (HTTP/HTTPS API / Rendezvous / STUN / WS打洞 / :21118 UDP中继)"]
        ADMIN["web-admin (Vue 3 Art Design Pro 静态内嵌)"]
    end

    MAC --> ABI
    WIN --> ABI
    ABI --> BRIDGE
    BRIDGE --> RD
    BRIDGE <-->|"HTTPS Bootstrap / WSS /api/v1/signal/ws / UDP :21118"| KFRS
    RD <-->|"Rendezvous :21116 / Relay :21117 / Direct P2P"| KFRS
    ADMIN --> KFRS
```

---

## 2. 状态所有权地图（Single Source of Truth）

| 状态域 | 唯一权威来源 | 同步方式 | 禁止事项 |
| --- | --- | --- | --- |
| 服务器地址、公钥、`signal_ws_url`、`udp_relay_addr`、`stun_addr` | `engine/kfr-rd-bridge/src/config.rs`（写入 `Config`） | 变更后自动调用 `service::notify_reload()` + `ws_signal_client::refresh()` | 禁止 Swift/C# 各自存一份 JSON 配置 |
| 账号登录态、同账号信任票据与 `user_info.id` | `engine/kfr-rd-bridge/src/api.rs`（`signed_in_server()` 校验） | 登录/同步自动补全 `/api/v1/auth/me` `id` 并通知 `kfr-service` | 禁止 `current_account()` 忽略服务器域名/协议变更返回过期账号 |
| 6 位临时密码与入站协助总闸门 | `engine/rustdesk/libs/hbb_common/.../shared_password.rs` | 文件锁跨进程同步 GUI 与 `kfr-service` | 禁止 GUI 与后台服务各自生成独立临时密码 |
| 设备显示名、9 位 ID 三位分节（`104 397 098`）与错误文案 | `engine/kfr-rd-bridge`（`rpc.rs` / `diagnostics.rs`） | RPC 返回规范字段 | 禁止 Swift/C# 各自维护多套 `FormatDeviceId` / 错词翻译 |
| 实时视频传输路由、FEC 恢复率与有效码率上限 | `engine/kfr-rd-bridge/src/multiproto/video_session.rs` + `session_ui.rs` | `kfr_video` 事件回调实时写入 `SessionUi` | 禁止硬编码 `"fec_recovery_rate": 0.0` 或隐藏公网码率钳制 |
| 媒体流路径（H.264/HEVC 视频帧） | KFR⇄KFR 走 `UdpMediaChannel (UDP+RS-FEC+Pacer)`；标准 RustDesk / 全封 UDP 回退 `conn.stream` | `connection_kfr_video.rs` + `io_kfr_video.rs` | 禁止 UDP 通道活跃时仍向 TCP 重复发视频帧 |

---

## 3. 全仓现存架构熵、断头线与规范偏离清单（源码取证）

### A. 底层性能与实测闭环缺口（战役 1）
1. **运行时视频码率与路由上限（T-003）**
   - Rust 的 VideoToolbox 编码器在自适应码率相对当前值变化达到 15%，或用户修改手动码率时，按新目标创建编码会话并从 IDR 开始。原生 Swift 编码器直接更新 `AverageBitRate` 与 `DataRateLimits`。Windows VRAM 编码器接收以 kbps 为单位的精确目标值。
   - 手动码率在连接畅通时直接使用路由允许的目标值。USB 与 LAN 上限为 500 Mbps，公网直连与中继上限为 120 Mbps。`KfrStreamBitrate`、会话统计与 `quality` 事件通过 `effective_ceiling_mbps` 和 `ceiling_reason` 返回当前路由上限和原因。
2. **视频传输与编码回归测试（T-003）**
   - `udp_channel_tests.rs` 通过真实 `kfrs` 验证 5% 丢包下的 UDP 视频、FEC 恢复，以及直连中断后同一会话切换至 `21118/udp` 的 `KFRU` 中继。`169.254.x.x` 路由测试和 `VideoQoS` 测试覆盖 USB 上限与 ABR 绕过。
   - Swift 和 Rust VideoToolbox 测试分别用 60 帧高熵滚动纹理 NV12 核验 10→80 Mbps 切换，要求后 30 帧字节数至少达到前 30 帧的 4 倍且切换首帧为 IDR。当前 Apple Silicon 实测通过：Swift HEVC `1,627,776 -> 7,888,021 bytes (4.85x)`，Rust `h264_videotoolbox` `1,363,611 -> 6,426,928 bytes (4.71x)`，Rust `hevc_videotoolbox` `1,326,219 -> 8,900,101 bytes (6.71x)`。Windows VRAM 实机待在 Windows 环境运行。
3. **跨端重复逻辑与浅模块残留（P1）**：
   - 证据：`FormatDeviceId` 在 `CcTheme.swift`、`RemoteAssistView.swift`、`RemoteSecurityViews.swift`、`MainWindow.xaml.cs`、`UiFactory.cs`、`RemoteAssistView.cs` 重复实现；`apps/windows/MainWindow.xaml:96-120` 残留 `Visibility="Collapsed"` 废弃容器；`engine/kfr-rd-bridge/src/tests.rs` 达 1,424 非空行逼近 1,500 行红线。
   - 证据：UI 层阻塞隐患：[MacSystemServiceHost.swift:124](file:///Volumes/FanXiangMac/MyOpenSource/KenFutRemote/apps/macos/Sources/KenFutRemoteMac/Host/MacSystemServiceHost.swift#L124) 使用同步 `task.waitUntilExit()`（虽放进异步方法但需确保不落主线程）。

### B. 操控与全天候日用体验检查（战役 2）
4. **双端遥测面板缺失 `effective_ceiling_mbps` 提示与单行 `kfr://` 接入码一键导入入口（P1）**：
   - 后端 `bootstrap_server` 已在 `e0130b8` 支持直接粘贴 `kfr://...` 单行接入码，但 macOS/Windows 网络设置页输入框提示文案与校验仍仅要求 `https://`，未放开 `kfr://` 一键导入。
   - 双端顶栏质量弹窗尚未展示 `effective_ceiling_mbps` 钳制原因与实时 UDP-FEC 恢复包数。

### C. 原生规范化 UI 几何与信息层级缺陷（战役 3）
5. **macOS 主窗口红黄绿交通灯骑在悬浮侧边栏圆角边框上（P0 视觉硬伤）**：
   - 证据：[MainSidebarView.swift:24-36](file:///Volumes/FanXiangMac/MyOpenSource/KenFutRemote/apps/macos/Sources/KenFutRemoteMac/Views/MainSidebarView.swift#L24-L36) 给自定义悬浮侧边栏加了 `.padding(.vertical, CcSpace.s2)`（顶部仅留 8pt）并叠加 `.ignoresSafeArea(.container, edges: .top)`，导致 macOS 左上角红黄绿按钮（`y ≈ 12..26pt`）直接压在侧边栏圆角描边线上。
   - 抄作业供体：`CodeEdit` / `Ice` / `SwiftUI-Agent-Skill`：改为原生贴边通高侧栏（或 `NavigationSplitView`），顶部为交通灯预留标准 `52pt` 标题栏安全区并同轴对齐右侧 52pt 顶栏，彻底消灭圆角边框与交通灯冲突。
6. **设备卡片重复「在线」标签 + 9 位设备号未分节与主次层级混乱（P0 信息层级）**：
   - 证据：[DeviceGridView.swift:146-156](file:///Volumes/FanXiangMac/MyOpenSource/KenFutRemote/apps/macos/Sources/KenFutRemoteMac/Views/DeviceGridView.swift#L146-L156) 缩略图左上角写 `● 在线`，同时 [DeviceGridView.swift:182-186](file:///Volumes/FanXiangMac/MyOpenSource/KenFutRemote/apps/macos/Sources/KenFutRemoteMac/Views/DeviceGridView.swift#L182-L186) 底部右侧又重复写一次 `在线`；裸设备号 `104397098` 未按 `104 397 098` 三位分节显示，缺少「主机名/别名为主标题 + 分节 ID 为等宽副标题」的清晰层级。
   - 同步清理 Windows 端 [MainWindow.xaml:96-120](file:///Volumes/FanXiangMac/MyOpenSource/KenFutRemote/apps/windows/MainWindow.xaml#L96-L120) 废弃的隐藏 `RustDesk 设备` 容器，统一双端设备卡片信息层级（参考 `localsend` + `FlClash` + `frontend-design` 反模板规范）。
