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
1. **硬件编码运行时动态改码率未证伪（P0）**：
   - 证据：[hwcodec.rs](file:///Volumes/FanXiangMac/MyOpenSource/KenFutRemote/engine/rustdesk/libs/scrap/src/common/hwcodec.rs#L183-L202) 直接调用上游 `self.encoder.set_bitrate()`，macOS `h264_videotoolbox` / `hevc_videotoolbox` 在 FFmpeg 运行期改 `avctx->bit_rate` 未必生效；[VideoToolboxHardwareCodec.swift](file:///Volumes/FanXiangMac/MyOpenSource/KenFutRemote/apps/macos/Sources/KenFutRemoteMac/Media/VideoToolboxHardwareCodec.swift#L243-L253) 仅初始化时写 `AverageBitRate`，无运行期 `setBitrate` 接口。
   - 证据：[sunshine_bitrate.rs](file:///Volumes/FanXiangMac/MyOpenSource/KenFutRemote/engine/rustdesk/src/server/sunshine_bitrate.rs#L60-L61) 在非 LAN/USB 路由将 `200/500 Mbps` 钳制至 `120 Mbps`，但遥测与 UI 未返回 `effective_ceiling_mbps` 告知用户。
2. **反作弊端到端集成测试尚未锁死（P0）**：
   - 尚缺 3 项防回归集成测试：① 真实 `kfrs` + Host + Client 5% 随机丢包下断言 `tcp_video_frames_sent == 0`、`fec_recovery_rate > 0.0` 及阻断直连后自动切 `:21118/udp` `KFRU` 中继；② 模拟 `169.254.x.x` USB 网桥连接断言 `routes.usb_wired == true`、`effective_ceiling_mbps == 500` 且绕过 ABR；③ macOS 高熵噪点帧 10→80 Mbps 运行期动态提码率字节翻 >=4 倍。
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
