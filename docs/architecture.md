# KenFutRemote 架构设计

Windows 首版由 Apollo 负责被控端采集、编码和 GameStream 服务，由原生客户端负责 Moonlight 会话、硬件解码和呈现。控制端和被控端可随同一个安装包交付，公网信令和中转由单一 Rust 服务端独立部署。局域网、IPv6 及可达的 P2P 路径保留 GameStream 原生传输；复杂 NAT 或弱网环境下通过 QUIC 建立控制隧道与无队头阻塞媒体中转。

客户端采用 **Shared Rust Core + Thin Native UI Shell** 路线：信令、加密配对、QUIC 桥接、Sidecar、遥测归因与会话状态机全部沉淀在共享 Rust 核心与极简 C ABI 边界内；UI 壳按平台使用原生技术栈（Windows 使用轻量原生窗口提供 `HWND` 并对接 D3D11 `FLIP_DISCARD` 同交换链渲染；macOS/iOS 可通过 Swift/SwiftUI 直接桥接同一 Rust 核心与 VideoToolbox/Metal）。

## Cargo Workspace 与原生分层布局

仓库采用 Monorepo 虚拟 Cargo Workspace（统一依赖版本、resolver、锁文件、`rust-version = "1.88"` 与 `AGPL-3.0-only` 许可），显式排除独立渲染原型 `examples/d3d11-overlay`。所有可执行 crate 与跨平台共享核心统一依赖 `kfr-protocol`，避免协议漂移；服务端与客户端共享同一套信令、票据与权限模型。

~~~text
Cargo.toml                        # Virtual Workspace (AGPL-3.0-only, MSRV 1.88)
Cargo.lock
THIRD_PARTY_NOTICES.md            # 开源组件与 GPLv3 §13 / AGPLv3 §13 组合合规说明
config/
  kfr-policy.default.json         # 默认 GPU/平台能力降级策略表 (M2+)
migrations/
  0001_init_multi_tenant.sql      # 多租户、用户、设备归属与好友共享 ACL 迁移脚本
crates/
  kfr-protocol/                   # 核心协议 (auth / signal / stream) + M2+ extensions/ 占位
  kfr-core/                       # 跨平台共享 Rust Core + 极简 C ABI (`native/include/kfr_stream.h`) + extensions/ 占位
  kfr-server/                     # 全 Rust 服务端 (`kfrs`): axum + sqlx(SQLite) + quinn(BBR)
  kfr-daemon/                     # 双端被控守护进程 (`kfrd`): Windows(Apollo) / macOS(Sunshine) + modules/ 占位
  kfr-cli/                        # 确定性 `--json` CLI (`kfr-cli`) 与 KFR_IN_MUX=1 守卫
apps/
  macos/                          # SwiftUI + AppKit 主界面薄壳 + 独立渲染队列 MetalStreamView (Swift 6)
  windows/                        # WinUI 3 主界面薄壳 + 独立 Win32/D3D11 DirectFlip 串流窗边界
web-admin/                        # 预留独立 TypeScript SPA 管理后台（M2+ 经 rust-embed 嵌进 kfrs）
examples/
  d3d11-overlay/                  # 独立构建的 Windows D3D11 Flip-Model 渲染 Demo
~~~

| 组件 | 职责与状态所有权 | 依赖与产物 |
| --- | --- | --- |
| `kfr-protocol` | 定义 M1 主干多租户/好友共享 ACL（`Tenant / User / DeviceRecord / DeviceShare`）、信令消息、短时票据与串流参数，并在 `extensions/` 预留 M2+ 轻量契约占位。 | 纯 Rust 库（`bytes`, `serde`, `serde_json`, `thiserror`）。 |
| `kfr-core` | 跨平台共享客户端核心：本机 `127.0.0.1` 中转桥接（中转态强约束 `packetSize <= 1024`）、L1→L2→L3 会话状态机、面向 UniFFI 的控制面边界与极简 C ABI 流媒体桥接（`kfr_stream.h`），`extensions/` 预留 M2+ 目录占位。 | `kfr-protocol`、`thiserror` 与 `cc` 构建的 C 桩；全量原生构建通过 `native/CMakeLists.txt` 链接 `moonlight-common-c` 与平台解码/呈现层。 |
| `kfr-server` (`kfrs`) | `axum` REST 管理与信令 API、`sqlx` SQLite 持久化（`ServerStorage` Trait 预留 PostgreSQL 切换）、Ed25519 设备在线认证、ACL 门控的 P2P 候选交换与单端口 `quinn` BBR QUIC 中转（可靠流 + 无队头阻塞 `DATAGRAM`）。默认强制要求 `--admin-token` / `KFR_ADMIN_TOKEN`（仅本地开发可显式开启 `--allow-insecure-local-admin`）。 | `kfr-protocol`、`axum`、`sqlx`、`quinn`、`ring`、`tokio`。单二进制支持 `--mode all\|signal\|relay`。 |
| `kfr-daemon` (`kfrd`) | Windows + macOS 双向被控守护进程：M1 采用 Attach 模式接入独立运行的 Windows `Apollo`（强制仅限 loopback 管理域、单槽位 180s OTP 契约）或 macOS `Sunshine`（复用 `ScreenCaptureKit + VideoToolbox + CGEvent`），并在 `modules/` 预留 M2+ 占位（含 Windows SudoVDA / macOS 用户态 `CGVirtualDisplay` 虚拟屏路线位）。 | `kfr-protocol`、`quinn`、`rustls`、`tokio`。部署前提：主机侧防火墙须禁止外部局域网访问 Apollo 管理端口 `TCP 47990`。 |
| `kfr-cli` (`kfr-cli`) | 面向脚本与 AI Agent 的确定性 CLI，统一 `--json` 响应信封与 `KFR_IN_MUX=1` 嵌套防套娃检查。 | `kfr-protocol`、`clap`、`serde_json`。 |
| `apps/macos` & `apps/windows` | 真原生 UI 薄壳：macOS 使用 SwiftUI + 独立串行队列 `CAMetalLayer`；Windows 使用 WinUI 3 主界面 + 独立 Win32 `HWND` 承接 D3D11 `FLIP_DISCARD` 同交换链渲染。 | 零业务逻辑，控制面经 UniFFI、渲染面经 `kfr_stream.h` 对接 `kfr-core`。 |

Cargo 管理 Rust 依赖和分发目标。原生流媒体层通过 `native/CMakeLists.txt` 管理 `moonlight-common-c`、ENet、密码库与平台 SDK；在尚未检出第三方原生子模块的开发环境中，`kfr-client/build.rs` 自动构建 `native/src/kfr_stream_stub.c` 以验证 Rust↔C FFI 契约。Rust 服务端选用 Quinn 的 `runtime-tokio` 和 `rustls-ring`（无 GC 停顿，直接复用 `kfr-protocol`，降低实时 UDP/QUIC Datagram 中转尾延迟）。Apollo 上游 CMake 交付独立可执行目标，沿用其独立版本和安装边界。 [Cargo Workspace](https://doc.rust-lang.org/cargo/reference/workspaces.html) · [Cargo build scripts](https://doc.rust-lang.org/cargo/reference/build-scripts.html) · [Quinn 构建 feature](https://github.com/quinn-rs/quinn/blob/7f612970bf44cb080e6f67fd9dcf130eac7879a3/quinn/Cargo.toml#L15-L39) · [Apollo 原生构建目标](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/cmake/targets/common.cmake#L1-L28) · [Moonlight 原生依赖](https://github.com/moonlight-stream/moonlight-common-c/blob/ff760406382ab819c1d371e954ac6a3de4f9984a/CMakeLists.txt#L15-L84)

### 极简 C ABI 与原生呈现边界

`kfr_stream.h` 采用极简单一交换入口 `kfr_exchange_client_interface()`，通过 ABI 版本号、不透明会话句柄 `KfrStreamSession`、定宽类型以及 `KfrClientCallbacks` 函数指针表完成双向绑定。分配方负责释放，借用缓冲区生命周期止于当前回调，停止并等候回调退出后销毁句柄；C/C++ 异常与 Rust panic 在各自 FFI 边界截获。按当前 `moonlight-common-c` 的进程全局会话状态，客户端首版串行启动与停止，每进程一条活跃串流。 [连接生命周期与全局状态](https://github.com/moonlight-stream/moonlight-common-c/blob/ff760406382ab819c1d371e954ac6a3de4f9984a/src/Connection.c#L17-L66) · [Limelight.h 会话接口](https://github.com/moonlight-stream/moonlight-common-c/blob/ff760406382ab819c1d371e954ac6a3de4f9984a/src/Limelight.h#L548-L581)

Windows 基线由原生 UI 壳持有 `HWND`，C/C++ 渲染器持有 D3D11 device 和 `DXGI_SWAP_EFFECT_FLIP_DISCARD` swap chain。解码回调交付压缩 decode unit，由硬件解码器直接输出 GPU 纹理，视频与 OSD/悬浮工具栏在**同一交换链**内合成并呈现，守住 DirectFlip / Independent Flip 零额外合成延迟路径。macOS/iOS 侧由原生 SwiftUI 壳持有窗口和 `CAMetalLayer`，复用同一 Rust 核心。`examples/d3d11-overlay` 保持独立工作区验证同交换链合成行为。 [Moonlight 解码器回调](https://github.com/moonlight-stream/moonlight-common-c/blob/ff760406382ab819c1d371e954ac6a3de4f9984a/src/Limelight.h#L254-L323) · [Microsoft DXGI Flip Model](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-flip-model)

## 连接握手、运行期改参与硬件策略表

为了将建连期不可变协商与运行期动态调节彻底解耦，协议层（`kfr-protocol`）将参数模型明确二分：

1. **一次性建连握手（`ConnectOptions`）**：
   - 携带客户端形态 `ClientType`（Desktop Windows / macOS / Linux / Mobile / CLI）、双端编解码硬件能力矩阵 `EncoderCap` / `DecoderCap`（H.264 / HEVC / AV1、4:2:0 / 4:4:4、HDR10、最高分辨率与帧率）、能力版本区间字典 `FeatureManifest`（`feature_name -> min..=max` 语义协商，替代硬编码版本号分支）、目标模式 `TargetMode`（`Desktop` / `FileOnly` / `PortForwardOnly` / `TerminalOnly`）及虚拟显示器请求。
2. **会话运行期热更新（`CaptureSettingRequest`）**：
   - 支持会话中调整目标码率、目标帧率（30 / 60 / 120 / 144 FPS）、静态桌面省流帧率（`still_fps` / `moving_fps`）、色彩采样 `ChromaFormat`（`Yuv420` / `Yuv444`）、HDR 开关、分辨率跟随策略，以及拥塞降级偏好（`MaintainResolution` / `MaintainFrameRate` / `Balanced`）。
3. **声明式硬件兼容性策略表（`config/kfr-policy.default.json`）**：
   - 策略引擎按 `role (host|client|any) × platform × gpu_regex × os_version_regex` 顺序匹配规则，针对老旧硬件或缺少特定硬件编解码模块的 GPU（如早期不支持 AV1 / HEVC 4:4:4 的显卡）自动执行降级，并输出结构化互斥原因码 `NegotiateMatchReason`（如 `HardwareProfileUnsupported`、`CodecNotSupportedByEncoder`、`CodecNotSupportedByDecoder`、`HdrChromaConflict`、`RelayBandwidthCapped`）供 UI 明确告知用户，避免静默回退到 CPU 软编解码导致高延迟与卡顿。

## 全链路逐帧微秒级遥测与六段卡顿归因

为了彻底消除串流卡顿时的“黑盒排查”，协议层与原生 C ABI（`KfrFrameTimingStats`）统一定义基于单调时钟（Windows `QueryPerformanceCounter` / POSIX `clock_gettime(CLOCK_MONOTONIC)`）的 **11 个逐帧微秒时间戳**：

- **被控端发送链**：`capture_start_us` → `capture_done_us` → `encode_start_us` → `encode_done_us` → `packetize_done_us` → `pacer_exit_us`
- **主控端接收链**：`recv_first_pkt_us` → `assembly_done_us` → `decode_start_us` → `decode_done_us` → `present_done_us`

客户端遥测聚合器对滑动窗口内的帧序列计算各段耗时的 `p50 / p90 / p99` 分位数，并在出现帧间隔超阈值或丢帧时自动输出六段卡顿归因枚举 `JankCause`：
- `Capture`：采集阶段超时
- `Encode`：编码阶段超时
- `Transport`：网络传输/组包抖动或 Pacer 排队积压
- `Decode`：客户端硬件/软件解码超时
- `Render`：呈现或交换链阻塞超时
- `FrameLoss`：序列号断层或未完成重组导致的整帧丢失

归因结论实时输出给同交换链 OSD 诊断面板与 `kfr-cli status --json`。

## Apollo / Moonlight 数据面

客户端先通过 GameStream HTTP(S) 读取 `/serverinfo` 并完成配对，使用已验证的客户端证书访问 `/applist`、`/launch` 或 `/resume`。启动或恢复得到 RTSP 地址，Rust 适配层把服务器地址、协商参数和会话密钥交给原生桥接库，随后 `LiStartConnection` 启动 RTSP 协商及音视频和输入。Apollo 负责 SudoVDA 与分辨率/帧率等主机配置、零拷贝捕获和硬件编码。`moonlight-common-c` 负责 RTSP、UDP 音视频接收、视频 FEC 与重组、控制及输入协议。 [Apollo GameStream 路由](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/src/nvhttp.cpp#L1717-L1738) · [Apollo 虚拟显示](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/README.md#L30-L38) · [Moonlight 连接初始化](https://github.com/moonlight-stream/moonlight-common-c/blob/ff760406382ab819c1d371e954ac6a3de4f9984a/src/Connection.c#L438-L511) · [视频接收与重组入口](https://github.com/moonlight-stream/moonlight-common-c/blob/ff760406382ab819c1d371e954ac6a3de4f9984a/src/VideoStream.c#L88-L155)

默认端口族以 47989 为基准：GameStream HTTP/TLS 为 TCP 47989/47984，RTSP 默认 TCP 48010，视频、控制、音频分别使用 UDP 47998/47999/48000；管理 HTTPS 使用 TCP 47990，部署中仅限本机管理域访问。 [Apollo 基础端口](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/src/config.cpp#L587-L599) · [GameStream HTTP/TLS](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/src/nvhttp.h#L44-L55) · [管理 HTTPS](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/src/confighttp.h#L14-L22) · [RTSP](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/src/rtsp.h#L19-L28) · [流媒体端口](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/src/stream.h#L16-L22)

## 三级传输回落、抗 QoS 优化与 QUIC Relay

~~~mermaid
flowchart LR
    UI["kfr-client · 原生 UI / GameStream 客户端"]
    Host["Apollo · 捕获 / 编码 / GameStream"]
    Daemon["kfr-daemon · 主机授权 / sidecar / bridge"]
    Relay["kfr-server · 信令 / QUIC relay"]
    UI <-->|"L1 直连 GameStream · HTTP(S) / RTSP / UDP"| Host
    UI <-->|"L1 直连 QUIC / LAN Direct :52888"| Daemon
    UI <-->|"L2 QUIC Datagram / L3 TLS 443"| Relay
    Relay <-->|"L2 QUIC Datagram / L3 TLS 443"| Daemon
    Daemon -->|"本机管理 HTTPS :47990"| Host
    Daemon <-->|"中转时的本地 GameStream 转发"| Host
~~~

### 三级选路回落（P2P / WireGuard 组网优先，中转仅作兜底）

1. **L1（P2P 直连 / 组网优先，榨干双端上行带宽）**：优先使用局域网直连（`:52888` 去中心化引导）、公网 IPv6、UPnP/NAT-PMP、STUN UDP 打洞，以及 **WireGuard / Tailscale / EasyTier 风格的端到端加密组网隧道**（对国内电信/联通/移动宽带、云 VPC 与跨境链路稳定性远优于纯公网 QUIC，规避国内运营商对 QUIC 的随机丢包与限速），全程零中转跳数，客户端亦可在局域网/组网内直接作为被控端（对等节点模式）。
2. **L2（国内轻量中继兜底：DERP / QUIC Datagram）**：仅在对称 NAT 无法打洞且无组网可达时，回落至自建 `kfr-server` 单端口中转（类似 Tailscale DERP / frp 兜底定位，依赖节点带宽）。TCP 控制面与 Sidecar 走可靠流，实时音视频与 ENet 输入走 RFC 9221 不可靠 `DATAGRAM`，避免队头阻塞。
3. **L3（TLS 443 终极兜底）**：在严格防火墙彻底封禁 UDP 的企业/校园网环境中，回落至标准 443 端口 TLS 隧道兜底，确保基本连通性。

### 广域网抗 QoS / 防劣化机制

- **BBR 拥塞控制 + MTU 保护**：QUIC Relay 默认启用 `BbrConfig` 避免运营商随机丢包导致 Cubic 窗口坍缩；客户端 `local_bridge` 在中转态自动将 `moonlight-common-c` 的视频 `packetSize` 下调并钳制至 `<= 1024` 字节，留足 QUIC Datagram 封装、内层加密头与路径 PMTU 余量。
- **Socket 层轻量包头混淆（`ObfuscatedUdpSocket`）**：提供可配置的 `quinn::AsyncUdpSocket` 包装器，对 UDP 载荷前 32 字节使用会话预协商掩码做对称 XOR 变换，消除静态握手报文特征。
- **无感动态端口跳跃（Port Hopping）**：利用 QUIC Connection ID 连接迁移特性，按固定周期（默认 30 秒）或持续高丢包阈值触发重新绑定本地 UDP 端口并调用 `endpoint.rebind_socket()`，不断流刷新五元组以规避网络侧单流 UDP 令牌桶限速。
- **抗 DNS 污染信令回落（`SignalingTransportFallback`）**：信令控制面支持多域名轮转与预置固定 IP 直连回落，固定 IP 回落阶段强制校验服务端证书 SPKI SHA-256 指纹，不放松 TLS 身份校验。

### 本地桥接与端到端保护

- **媒体中转桥接**：客户端 `local_bridge` 在 `127.0.0.1` 暴露会话专属 GameStream 端口族视图，主机侧 `quic_bridge` 转发至本机 Apollo；客户端仍按原主机证书校验 GameStream TLS。管理端口 `47990` 永不对外转发。 [Quinn 双向流](https://github.com/quinn-rs/quinn/blob/7f612970bf44cb080e6f67fd9dcf130eac7879a3/quinn/src/connection.rs#L343-L384) · [Quinn DATAGRAM 大小和缓冲](https://github.com/quinn-rs/quinn/blob/7f612970bf44cb080e6f67fd9dcf130eac7879a3/quinn/src/connection.rs#L529-L607) · [RFC 9221](https://www.rfc-editor.org/rfc/rfc9221)
- **票据与端到端加密**：`kfr-server` 签发的短时中转票据绑定两端设备公钥、用途、方向、有效期及允许流；中转节点仅转发密文，不拥有内层媒体与 Sidecar 会话密钥。

## LAN Direct IP 离线直连模式

当处于离线局域网、专线环境或用户希望零公网服务器直连时，`kfr-daemon` 在本地监听 `TCP/UDP :52888`（可配置）提供 Direct IP 引导服务（参考 CrossDesk 的离线直连设计）：

1. **TLS 1.3 + SPKI SHA-256 TOFU 指纹锚定**：首次连接记录主机证书的 SPKI SHA-256 指纹；后续连接若指纹发生变化，客户端触发强告警并阻断自动连接。
2. **Argon2id 6 位连接口令 + 限流**：主机在本地生成或由用户配置 6 位高熵连接口令，以 Argon2id 校验并实施失败计数与时间窗口退避限流。
3. **直签 Apollo OTP**：校验通过后直接在本地通道完成会话授权与 Apollo OTP 配对并切换直连串流，完全不依赖 `kfr-server`。

## 办公协同 Sidecar 与延迟物化文件剪贴板

Sidecar 通道承载双向剪贴板、大文件断点续传、反向 TCP 端口映射与远程终端，流控与背压与实时音视频分离。

### 跨平台延迟物化文件剪贴板（Offer / Pull）

借鉴 CrossDesk 的延迟物化架构，用户在一端 `Ctrl+C / Cmd+C` 复制文件或目录时，**不立即上传文件内容**，仅经 Sidecar 发送轻量 `FileOfferList`（包含 `file_id`, `relative_path`, `size`, `mime`, `session_token`, `revision`）；只有当对端真正触发粘贴或读取打开时，才按需发送 `FilePullRequest` 并以 `FileTransferChunk`（携带 `offset` 与 `CRC32` 校验，支持断点续传）流式拉取：

- **Windows 适配器边界**：专用 OLE STA 线程通过 `OleSetClipboard` 发布自定义 `IDataObject`（`CFSTR_FILEDESCRIPTORW` + `CFSTR_FILECONTENTS` `TYMED_ISTREAM`）。
- **macOS 适配器边界**：使用 `NSPasteboard` marker 文件 + `FSEvents` 监听 + 独占原子 rename 物化目标文件。（macOS 虚拟显示器路线备忘：基于用户态 `CGVirtualDisplay` 私有/系统框架调研与适配。）
- **Linux 适配器边界**：运行时动态探测并加载 `FUSE 3 / FUSE 2` 挂载只读虚拟目录，按读取偏移触发远端分块拉取。

## Windows 跨 Session 服务监管、单实例仲裁与隐私屏恢复

借鉴 RustDesk 与 CrossDesk 的系统服务实践，`kfr-daemon` 在 Windows 上明确分为两层：

- **Session 0 `LocalSystem` 服务进程**：负责守护进程常驻、监听物理 Console Session 变更（`WTS_SESSION_CHANGE`）、监控 `Winlogon` 锁屏与 UAC 安全桌面切换并向控制端广播 `SecureDesktopState`，同时监管交互用户进程与 Apollo 生命周期。
- **目标交互 Session User Helper**：在当前登录用户的桌面会话中运行，负责剪贴板、OLE 虚拟文件与用户态提示交互。
- **被控端单实例仲裁协议**：新启动实例通过本机 IPC 发送 `identify` 与周期性 `heartbeat`，若检测到合法存活主实例，主实例返回 `youAreRejected` 及明确原因码（如 `AlreadyActive`、`ElevationMismatch`、`SessionConflict`），避免多实例争抢端口或剪贴板钩子。
- **隐私屏与虚拟显示器安全恢复状态机**：将物理显示器遮罩、SudoVDA 虚拟显示器挂载、分辨率变更和本机静音统一纳入托管事务状态机；当最后一个控制端断开、系统进入锁屏、UAC 超时或进程异常退出时，状态机保证按逆序可靠清理遮罩、卸载虚拟屏、恢复物理显示器原始模式并恢复本机音频状态。

## 面向脚本与 AI Agent 的 `kfr-cli` 与 MCP 协同边界

- **确定性 JSON CLI（`kfr-cli`）**：通过本机 IPC（Windows Named Pipe / macOS `CFMessagePort` / Unix Domain Socket）与客户端或守护进程通信。所有子命令（`status`, `device list|connect|disconnect`, `term`, `mcp-observe`）支持 `--json` 稳定响应信封：
  `{"success": bool, "data": ..., "error": {"code": "...", "message": "..."}, "timestamp": u64}`。
- **终端防嵌套套娃机制**：通过 `kfr-cli term` 或内置终端进入远端 Shell 时，默认注入环境变量 `KFR_IN_MUX=1`；当子命令检测到当前环境已存在 `KFR_IN_MUX=1` 时，主动阻止在远端会话内再次发起同链路嵌套连接（除非显式 `--allow-nested` 覆盖）。
- **MCP 观察与人类接管安全护栏**：`mcp-observe` 每次返回桌面状态与快照句柄时附带单调递增的 `generation_id`（用于防止 AI Agent 基于过期画面执行误操作），并严格执行**“本地或远端人类键鼠输入一旦介入，立即挂起 Agent 自动控制并置位 `human_override_active`”**的硬护栏。

## 正常配对与免开 Web UI 的源码调用路径

标准 Moonlight PIN 配对前四阶段使用 GameStream HTTP，最后一步使用客户端证书连接 GameStream HTTPS。客户端检验主机签名和挑战结果，保留主机证书用于后续 TLS 校验。 [Moonlight Qt 配对调用](https://github.com/moonlight-stream/moonlight-qt/blob/990229fbb8bd31348adb773c1a3f0a624145cb1d/app/backend/computermanager.cpp#L601-L648) · [Artemis 握手](https://github.com/ClassicOldSong/moonlight-android/blob/c5cf27f4dc822db0e863c4691e7a70c74bea977a/app/src/main/java/com/limelight/nvstream/http/PairingManager.java#L201-L325)

~~~mermaid
sequenceDiagram
    participant C as Moonlight PairingManager
    participant H as GameStream 配对处理器
    participant A as 已认证的主机管理员 / kfr-daemon
    C->>H: GET /pair · getservercert（客户端证书、salt）
    Note over H: 创建待配对会话，暂缓回复
    A->>H: 提交 PIN 或经本机管理 HTTPS 签发 OTP
    H-->>C: getservercert 派生会话密钥，返回主机证书
    C->>H: GET /pair · clientchallenge
    H-->>C: 返回加密的挑战响应与主机挑战
    C->>H: GET /pair · serverchallengeresp
    H-->>C: 返回由主机私钥签名的配对证明
    Note over C: 验证主机签名和挑战结果
    C->>H: GET /pair · clientpairingsecret
    H-->>C: 核验挑战哈希及客户端签名后登记客户端
    C->>H: HTTPS GET /pair · pairchallenge（携带客户端证书）
    H-->>C: 通过证书校验后确认配对
~~~

### KenFutRemote 的已授权配对策略

1. **主机授权优先**：双方预先绑定设备公钥，daemon 校验控制端设备私钥持有证明（Ed25519），把授权绑定到身份、用途、短时有效期和一次性会话。
2. **Apollo 优先走 OTP**：`kfr-daemon` 使用本机管理员会话调用 Apollo `POST /api/login` 与 `POST /api/otp`（180 秒有效、单槽位、一次性消耗），将高熵 passphrase 与短时 OTP 仅经端到端加密通道交付给已批准的客户端，不落日志与信令存储。 [Apollo 登录与路由](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/src/confighttp.cpp#L1460-L1535) · [OTP 与 PIN 处理](https://github.com/ClassicOldSong/Apollo/blob/adc5c5a0bd80831ce495434bb16aee2cd4175fb8/src/confighttp.cpp#L1232-L1297)
3. **标准 Moonlight / Sunshine / Wolf 兼容 PIN**：对不支持 OTP 的对端保留标准 PIN 审批；撤销设备时同步收回 KFR 中转票据并调用上游取消配对接口，确保直连与中转同步失效。

## 开源参考项目与许可合规矩阵

本仓库立项即采用 **AGPL-3.0-only**。依据 GNU GPLv3 §13 与 AGPLv3 §13，AGPL-3.0 工程可合法与 GPL-3.0 及 LGPL-3.0 开源模块组合，同时保留各自原始版权头与对应源码义务（详见 `THIRD_PARTY_NOTICES.md`）。

| 上游开源项目 | 参考 Commit | 许可证 | 在 KenFutRemote 中的角色 |
| --- | --- | --- | --- |
| ClassicOldSong/Apollo | `adc5c5a` | GPL-3.0 | Windows 被控端独立串流进程（零拷贝编码、SudoVDA 虚拟显示、OTP 与客户端权限管理） |
| moonlight-stream/moonlight-common-c | `ff76040` | GPL-3.0 | 客户端 C 协议库（RTSP、RTP/FEC、ENet 控制与输入），经 `kfr_stream.h` 桥接 |
| ClassicOldSong/moonlight-android (Artemis) | `c5cf27f` | GPL-3.0 | 移动端解码、触控与 Apollo 扩展协商参考 |
| kunkundi/crossdesk | `cc2ca42` | GPL-3.0-only | LAN Direct IP (`:52888`) 引导、跨平台 Offer/Pull 延迟物化文件剪贴板与 MCP 人工接管护栏参考 |
| kunkundi/crossdesk-server | `0212530` | LGPL-3.0 | 轻量设备注册与信令会话路由参考 |
| kunkundi/minirtc | `eb20825` | LGPL-3.0 | 传输观测与跨平台媒体模块拆分参考 |
| EasyTier/EasyTier | `dbd665d` | LGPL-3.0 | 候选自建 P2P overlay、UDP 打洞与 no-TUN 代理参考 |
| rustdesk/rustdesk | `e78e6ab` | AGPL-3.0 | Windows Session 0 服务监管、交互用户进程、隐私屏与文件任务参考 |
| games-on-whales/wolf | `10f286b` | MIT | Linux 互操作对端、Moonlight 配对与本机 Unix Socket 管理参考 |
| OsmiumRemote/Osmium | `9a80da0` | MIT | 原生客户端体验与 SDL3 相对鼠标捕获参考 |
| quinn-rs/quinn | `7f61297` | MIT / Apache-2.0 | 纯 Rust QUIC 传输实现（BBR、Streams 与 RFC 9221 `DATAGRAM`） |

## 交付验证顺序

1. **M0 框架基线（当前阶段）**：Monorepo 5 个 Crate + `kfr_stream.h` C ABI 桩编译通过，核心协议、硬件策略匹配、11 时间戳六段归因、CRC32 文件分块、前 32 字节 XOR 混淆、隐私屏恢复状态机、CLI JSON 信封与 FFI 握手单元测试全绿。
2. **M1 Windows LAN 基线**：接入本机 Apollo OTP 登录与 `moonlight-common-c` + D3D11 `FLIP_DISCARD` 同交换链渲染，实机验证 4K 60/144FPS 直连与 OSD 六段归因。
3. **M2 直连 Sidecar 与 LAN Direct**：打通 `:52888` SPKI TOFU + Argon2id 离线引导、Offer/Pull 文件剪贴板与分块断点续传。
4. **M3 公网 P2P 与抗 QoS QUIC Relay**：打通 `kfr-server` 单端口 BBR QUIC Datagram 中转、1024 字节 MTU 保护、包头混淆与动态端口跳跃，并在受控丢包/限速网络下实测延迟与恢复时间。
