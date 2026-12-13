# KenFutRemote 架构设计

## kfrs Server

```bash
cargo build --locked --release -p kfr-server
./target/release/kfrs serve --public-host example.test --tls-auto
./target/release/kfrs admin info --json
./target/release/kfrs admin reset-password --json
./target/release/kfrs invite create --uses 1 --ttl-hours 24 --json
```

| Default port | Service |
| --- | --- |
| TCP 21114 | HTTP API, `/admin`, and authenticated WebSocket signaling |
| TCP 21115 | RustDesk NAT and online-status queries |
| TCP and UDP 21116 | RustDesk rendezvous, peer registration, and STUN over UDP |
| TCP 21117 | RustDesk relay |
| UDP 21118 | KFRU media relay and STUN |

The client accepts a server URL or a `kfr://` access code. It saves the ID server, TCP relay, API URL, Ed25519 key, WebSocket URL, UDP relay, STUN address, and access code from `/api/v1/bootstrap`. The access code includes the expected fingerprint of the Ed25519 key. RustDesk derives the NAT port from the ID port minus one, which is also the server default when `--id-port` changes.

The HTTP API defaults to loopback when `--public-host` is `localhost`. Use `--http-bind` or `KFR_HTTP_BIND` to set the HTTP listener IP explicitly. `--public-host` sets the published addresses. With `--tls-auto`, the server creates a self-signed HTTPS certificate for that host. Trust the certificate on each client or configure a reverse proxy with a trusted certificate. The rendezvous and relay listeners use the RustDesk wire protocol on their own ports.

On first startup, `kfrs` creates `admin`. Set `KFR_ADMIN_PASSWORD` to supply the initial password. A direct `kfrs serve` shows the initial password once. The Docker and systemd deployments set `KFR_HIDE_INITIAL_PASSWORD=true` to keep it out of service logs. For a background service with no configured password, use `kfrs admin reset-password` to generate and display a new one. `admin-info.json` holds addresses, ports, the public key, and a recovery hint. The `admin-token` file contains a separate bearer token for the admin API. The default data directory is `./data`. Pass the same `--data-dir` to administrative CLI commands when using a custom directory.

Registration starts invite-only. The admin settings API persists changes to public registration and the shared per-session relay rate limit. `--relay-max-mbps-per-session` seeds the rate on a new database. Paired TCP streams share the rate, and the admin API reports byte counts and sampled bit rates in each direction.

The admin invites API reports the original limit and redemption count for new invites. Older rows only record remaining uses, so their displayed limit and redemption count are minimum estimates.

`POST /api/v1/devices/heartbeat` accepts `peer_id`, optional `name` and `platform`, and the RustDesk base64 `uuid` when linking a peer already known to rendezvous. Older clients can recover their stored account ID with authenticated `GET /api/v1/auth/me`. `POST /api/v1/sessions/trust-ticket` signs the compact UTF-8 JSON fields `nonce`, `caller_user_id`, `target_peer_id`, and `exp` in that order. For a device row that predates UUID binding, `bind_target_key` lets the client accept a signed payload that appends the registered `target_public_key` in standard base64. The host verifies the detached Ed25519 signature using the server key, checks the target binding, and rejects expired or replayed tickets. Tickets expire after 120 seconds.

After a secured remote desktop login, KFR peers negotiate a video channel over the reliable stream and derive its key from a fresh session seed. The bridge publishes USB, LAN, Tailscale, IPv6, and STUN candidates on the authenticated WebSocket. Both peers receive the same punch timestamp. The UDP media channel probes directly and starts KFRU registration after 600 ms without confirmation. It authenticates KFRF shards with per-session keys before reassembly on both routes.

The host sends H.264 and HEVC video over the active UDP channel with Reed–Solomon FEC. USB and LAN routes send without pacing. Authentication, audio, clipboard, files, terminal, and keyframe requests use the reliable stream. The controller injects recovered frames into the existing decoder and requests a keyframe when a frame cannot be recovered. Reliable video resumes when UDP closes or the controller selects `rustdesk_compat`. Session statistics report the route carrying video and the observed FEC recovery rate.

Supply the built admin UI through `--web-admin-dir` or `./web-admin/dist`. The binary includes a status and setup page for installations without the UI bundle.

### Linux deployment

Run the installer on x86_64 or aarch64 Linux. It uses systemd by default and verifies the automatic GitHub release download against `SHA256SUMS.txt`.

```bash
curl -fsSL https://raw.githubusercontent.com/IsKenKenYa/KenFutRemote/main/deploy/install-kfrs.sh | sudo bash -s -- install --public-host example.test
sudo -u kfrs /usr/local/bin/kfrs admin reset-password --data-dir /var/lib/kfrs
```

Omit `--public-host` for automatic public IP detection. Use `--mode docker` on a host with Docker and the Compose plugin. Use `--bin` or `--url` to install a specific binary. Repeat the same install command to resume or upgrade. The `status`, `logs`, `info`, `reset-password`, and `uninstall` subcommands manage the installed service. Uninstall preserves both the data and configuration.

The systemd service reads `/etc/kfrs/kfrs.env` and stores data in `/var/lib/kfrs`. Run `sudo systemctl restart kfrs` after editing that file. The installer’s Compose deployment reads `/opt/kfrs/.env` and stores data in `/opt/kfrs/data`. After editing its `.env` file, run `sudo docker compose --env-file /opt/kfrs/.env -f /opt/kfrs/docker-compose.yml up -d`. Both deployments support `PUBLIC_HOST`, `KFR_TLS_AUTO`, `KFR_RELAY_MAX_MBPS_PER_SESSION`, and optional `KFR_ADMIN_PASSWORD`.

To build the Compose image from a checkout, copy `deploy/.env.example` to `deploy/.env` and set `PUBLIC_HOST`. Create the bind-mount directory and start the service from the repository root.

```bash
sudo install -d -m 0700 -o 10001 -g 10001 deploy/data
docker compose --env-file deploy/.env -f deploy/docker-compose.yml up -d --build
```

The Docker build includes `web-admin/dist` when it has already been built. The release archive uses the admin page embedded in the binary. When replacing an older Compose deployment, stop its services before starting `kfrs` on the same ports. Existing data directories are preserved. Accounts from the old API service require separate migration.

## Archived handrolled architecture

The sections below describe the design archived at `archive/kfr-v1-handrolled`.

KenFutRemote 采用 **Shared Rust Core + Thin Native UI Shell**：认证、配对、会话状态机、媒体传输与权限仲裁全部在 `crates/kfr-core` 内实现，Windows（WinUI 3 + Win32/D3D11）、macOS（SwiftUI/AppKit + Metal/VideoToolbox）只做视图与平台编解码适配。

当前数据面是 **单一 QUIC 端口 `:52888` + 单一内存 TLS 1.3 证书 + ALPN 复用**，由 `kfr-core` 统一宿主承载认证引导（`kfr-lan-direct-v1`）、加密媒体流（`kfr-media-v1`）、Sidecar 文件/剪贴板/PTY 终端（`kfr-sidecar-v1`）与 TCP 端口映射（`kfr-portfwd-v1`）；`kfr-daemon`（`kfrd`）承担系统服务态 `:52888` 认证与控制面、Session 0 桌面切换/SendSAS、隐私屏 helper 托管、macOS 虚拟显示器控制与经调用者 UID/PID 校验的本地 IPC。

## Cargo Workspace 与分层

~~~text
crates/
  kfr-protocol/   # 认证、信令、串流参数、媒体扩展（MediaHello/MediaAccept/SessionPermissions）
  kfr-core/       # 共享核心：状态库、身份、unified `:52888` host/client（媒体/Sidecar/端口映射）、C ABI (kfr_stream.h)
  kfr-server/     # kfrs：axum 信令 + sqlx(SQLite) + quinn(BBR) 单端口 relay
  kfr-daemon/     # kfrd：系统服务态 LAN Direct 引导 / Session 0 控制 / 本地 IPC（legacy attach 已移除）
  kfr-cli/        # 确定性 --json CLI 与 KFR_IN_MUX=1 守卫
apps/
  macos/          # SwiftUI + AppKit + CAMetalLayer（VideoToolbox 编解码）
  windows/        # WinUI 3 + 独立 Win32 HWND + D3D11 FLIP_DISCARD 同交换链
config/
  kfr-policy.default.json   # role/platform/gpu/os 策略表（含原因码）
migrations/
  0001_init_multi_tenant.sql
~~~

| 组件 | 职责 |
| --- | --- |
| `kfr-protocol` | 线协议与领域模型：多租户/设备 ACL、信令、票据、`ConnectOptions`/`CaptureSettingRequest`、媒体扩展与权限位图。 |
| `kfr-core` | 单一状态根（`kfr-state.json` + `identity/`）、Ed25519/TLS 身份、unified `:52888` host（含 Sidecar 与端口映射）、媒体 host/client、E2EE、仲裁与 C ABI。 |
| `kfr-server` | REST 管理与信令、Ed25519 设备认证、ACL 门控、短时 relay 票据、QUIC relay（可靠流 + RFC 9221 DATAGRAM）。 |
| `kfr-daemon` | 系统服务态 LAN Direct 引导、Session 0 辅助控制与本地 IPC；M1 的 Apollo/Sunshine attach 已删除。 |
| `kfr-cli` | 面向脚本/AI 的稳定 JSON 信封与嵌套会话护栏。 |
| `apps/*` | 零业务逻辑：控制面经 C ABI / Swift 桥接，渲染面经 `kfr_stream.h` 与平台解码器。 |

## 单端口 `:52888` 实时媒体面

两端都在进程内完成采集、编码、传输、解码与呈现，全部通道复用同一个 UDP `:52888` 与同一份 TLS 1.3 证书：

| 通道 | 承载 | 说明 |
| --- | --- | --- |
| `ALPN "kfr-lan-direct-v1"` | 双向流 | 6 位口令（Argon2id）与 Ed25519 免码配对的认证引导，签发 60 秒单次会话令牌 |
| `ALPN "kfr-media-v1"` 控制双向流 | JSON `SessionControlMsg` | 能力协商、E2EE 密钥交换、剪贴板（文本/PNG）、光标形状、显示器列表、码率与画质热更新、权限位图 |
| `ALPN "kfr-media-v1"` 单向流 | 每帧一条 | 26 字节 `VideoFrameHeader` + Annex-B 或 AV1 载荷，帧级不排队阻塞 |
| `ALPN "kfr-media-v1"` DATAGRAM | 二进制 | 键鼠事件、Opus 48 kHz 立体声 10 ms 帧、时钟同步 |
| `ALPN "kfr-sidecar-v1"` 双向流 | JSON 行帧 | 远端卷/目录浏览、分块文件上传下载、延迟物化剪贴板、真实 PTY 远程终端 |
| `ALPN "kfr-portfwd-v1"` 双向流 | JSON 握手 + 原始字节流 | 经会话鉴权与 `:47990` 管理端口护栏的 TCP 端口映射 |

- **媒体端口**：认证响应字段为 `media_port`（旧对端的 `gamestream_port` 由 serde alias 兼容）；单端口架构下它恒等于 `:52888`。
- **能力与策略**：`HostMediaCapabilities`（编码格式位）基于平台实时硬件编解码探测结果进行协商（`config/kfr-policy.default.json` 供诊断与客户端策略评估参考）；Windows 与 macOS 主机当前均编码并上报经实测通过的 4:2:0 8-bit SDR 硬件流（macOS 主控端具备 10-bit P010 Metal 渲染管线）；静态桌面按协商出的 `static_fps`（1–15）降频，首帧或输入立即恢复实时帧率。
- **权限位图**：`SessionPermissions`（查看/键鼠/声音/剪贴板/文件/端口映射/隐私屏）由被控端唯一持有，握手时裁剪下发；每个入站 DATAGRAM 与控制消息都重新校验，撤销后下一个包即丢弃并向主控端推送 `permission_revoked`；丢弃计数经 `kfr_core_host_status_json` 的 `permission_denials` 暴露，热路径不写日志。
- **音频**：Opus 48 kHz 立体声、10 ms 一帧、恒定码率、低延迟模式，一帧一个 DATAGRAM；主机侧对任意长度 PCM16 重新切帧并自行分配序号。

## 认证、配对与设备身份

- **身份根**：单一 Ed25519 PKCS#8 私钥同时用于 TLS 1.3 证书与客户端免码签名；状态根固定为 Windows `%LOCALAPPDATA%\KenFutRemote\`、macOS `~/Library/Application Support/KenFutRemote/`，无跨目录回退。
- **临时协助**：6 位口令（Argon2id）+ 失败计数/时间窗退避；每次会话签发 60 秒单次令牌。
- **永久无人值守**：首次 6 位码后，被控端把主控端 Ed25519 公钥写入 `paired_clients`；后续连接直接 `PublicKeyAuth`（±120s 时间窗 + 一次性 nonce 防重放），不弹口令框，可随时撤销。
- **设备身份与地址解耦**：`device_id` 由对端 SPKI SHA-256 确定性派生（`dev-<32hex>`），`last_endpoint` 随 DHCP/换网更新；状态库维护 `endpoint_index`，同一设备换地址仍是一条记录，TOFU 指纹按 `device_id` 锚定。
- **TOFU**：首次连接记录 SPKI 指纹；后续指纹变化触发强告警并阻断自动连接。

## 会话仲裁与拒绝码

| 当前状态 | 新连接 | 决策 |
| --- | --- | --- |
| 无活动会话 | 已授权 | `Accepted` |
| 有活动会话 | 同一非空 `client_device_id` | `Takeover`（旧会话关闭码 4 / `preempted_by_owner`，等待 ≤800 ms 清理后注册新会话） |
| 有活动会话 | 不同设备 / 空值 / `unknown` | `Reject(host_busy)` |
| 握手并发超限（媒体 4 / 授权 32） | 任意 | 接受连接并返回结构化拒绝 `queue_full`，不静默 `refuse` |

拒绝码统一为 `MediaRejectReason`（`unauthorized_session`、`invalid_auth`、`no_common_codec`、`view_permission_denied`、`host_busy`、`preempted_by_owner`、`queue_full`），仍写入 `MediaAccept.reason` 字符串字段，兼容旧客户端。

**会话仲裁身份绑定**：凡携带 Ed25519 公钥的请求，若申报的 `client_device_id` 采用 `dev-<32hex>` 规范格式，握手期强制核对其等于 `SHA-256(ed25519_pub)[..16]` 派生值，且 `issue_media_session` 统一以公钥派生 ID 作为仲裁键；无公钥临时口令会话统一隔离在 `temp:` 命名空间内，无法触发已配对公钥设备的同设备接管。

## 传输与 Relay

当前客户端生产主路径为 **L1 局域网/组网直连 (`:52888`) + L2 BBR QUIC Relay**：

- **L1 直连**：同一局域网或组网可达路径直接拨 `:52888`（QUIC + TLS 1.3 + SPKI 校验）。
- **L2 Relay**：`kfr-server` 单端口 QUIC 中转，凭一次性 64 字节票据配对（`session_tag` 相同、role 相反），内置单会话令牌桶限流（`--relay-max-kbps-per-session`）、半开等待与空闲会话自动回收，以及内嵌零依赖 `/admin` 管理控制台（`web-admin/index.html`，支持实时遥测、一键踢出会话与吊销设备）。
  - **DATAGRAM**：转发前校验 9 字节头（`tag` + `channel`，输入=1、音频=2）；不改变内层 E2EE。
  - **单向流（视频）**：`accept_uni() → open_uni()` 8 KiB 分块转发，传播 FIN/RESET/STOP；每方向 256 并发放行，超限拒绝新流。
  - **双向流**：控制面与 Sidecar/端口映射独立桥接。
  - **BBR**：relay 默认 `BbrConfig`，避免随机丢包导致窗口坍缩。
- **E2EE**：X25519 + HKDF + ChaCha20-Poly1305；直连路径已有 TLS 1.3，内层加密可按策略关闭；Relay 路径强制开启，中转节点仅转发密文。
- **核心库已就绪、待后续版本接入生产路径的能力**：
  - **跨网 STUN UDP 打洞**：`kfr-core::extensions::p2p` 已实现 STUN 探测与并发打洞原语，待与服务端实时候选交换完整联动。
  - **L3 TCP/TLS 443 回退**：`kfr-protocol` / `kfr-core` / `kfr-server`（`--tls-fallback-bind`）已实现基于 `tokio-rustls` TLS 1.3 + SPKI SHA-256 指纹校验的帧隧道与单元测试，待接入桌面端媒体主连接器。
  - **多中转节点选路**：服务端已提供经鉴权的 `GET /api/v1/relay/nodes` 列表接口，当前客户端严格以服务端签发票据中的 `relay_addr` / `relay_spki_pin_hex` 为唯一权威。
  - **Windows IDD 虚拟显示器**：动态加载框架已就绪，驱动签名与分发将在后续版本接入。
- **用户地址簿、2FA 与审计**：`migrations/0002_address_book_totp_audit.sql` 持久化云端地址簿（别名、分组、标签、备注、收藏）、RFC 6238 TOTP 双因素认证（登录令牌签发强校验）与可信设备一键吊销/审计日志，macOS 与 Windows 客户端均已异步非阻塞接入。

## C ABI 边界

`crates/kfr-core/native/include/kfr_stream.h` 是客户端与共享 Rust 核心的主要 C ABI 头文件：

- 状态与身份：`kfr_core_store_*`、`kfr_core_direct_connect_json`、`kfr_core_host_start/set_assist_config/status_json/stop`。
- 媒体：`kfr_core_media_host_*`（`start/authorize_session/send_frame/stop`）、`kfr_core_media_client_*`（`connect/granted_permissions/send_input/set_control_callback/set_audio_callback/send_control_json/disconnect`）、`kfr_core_media_client_connect_relay` 与 `kfr_core_host_attach_relay`（host attach 与 client connect 必须并发调用，host 等待上限 10s → `relay_timeout`）。
- 分配方负责释放；借用缓冲区生命周期止于当前回调；停止并等待回调退出后销毁句柄；panic/异常在 FFI 边界截获。

## 遥测与卡顿归因

协议与 C ABI 定义了 11 个单调时钟时间戳（`capture_start → capture_done → encode_start → encode_done → packetize_done → pacer_exit`；`recv_first_pkt → assembly_done → decode_start → decode_done → present_done`）与六段 `JankCause`（Capture/Encode/Transport/Decode/Render/FrameLoss），并提供 `kfr_core_telemetry_classify_jank` 与媒体收发循环的逐帧 OSD 埋点展示。

## 平台壳与渲染边界

- **Windows**：WinUI 3 主界面 + 独立 Win32 `HWND` 承接 D3D11 `FLIP_DISCARD` 同交换链；解码输出 GPU 纹理，视频与 OSD 在同一交换链合成，守住 DirectFlip。
- **macOS**：SwiftUI/AppKit + 独立渲染队列 `CAMetalLayer`；VideoToolbox 编解码，`CAMetalDisplayLink` 呈现。

## Sidecar、LAN Direct 与 CLI

- **Sidecar**：双向剪贴板（文本 / PNG / 文件暂存物化）、双栏分块文件传输、本地到远端回环 TCP 端口映射（`kfr-portfwd-v1`，`:47990` 禁转护栏）、远程 PTY 终端；与实时媒体通道分离，独立背压。
- **LAN Direct**：离线/专线场景 `kfr-daemon` 监听 `:52888` 提供认证与控制面本地 IPC（不直接承担桌面视频采集）；`--attach`、`--dry-run`、`--relay-addr` 等 M1 legacy attach 已移除，调用时显式返回 `legacy attach removed`（退出码 1）。
- **CLI**：`kfr-cli` 提供确定性 `--json` 工具链（探测、脱敏、候选排序、端口校验与本地 PTY 命令执行），统一 `{"success","data","error","timestamp"}` 信封；`KFR_IN_MUX=1` 防止远端会话内嵌套。

## Super-Assembly

- `GET /api/v1/mesh/config` 使用账号 Bearer 令牌。服务端签名密钥与账号 ID 决定 EasyTier 网络名和凭据。传入 `peer_id` 时返回 `10.144.0.0/16` 中的确定性 IPv4 地址。未传入时 `mesh_ipv4` 为 `null`。可通过 `KFR_EASYTIER_PEERS` 提供逗号分隔的引导节点，默认列表为空。
- `/api/v1/signal/ws` 在同账号设备间转发 `apollo_pair_request` 和 `apollo_pair_response`。`assembly_caps` 向同账号在线设备广播。使用 `assembly_caps_query` 和 `target_peer_id` 可查询在线连接上已发布的能力。转发消息的 `from_peer_id` 由服务端按连接身份填写。
- `scripts/setup-super-assembly.sh` 默认把 EasyTier 装入 `~/.cache/kfr-assembly/bin/`。`--target` 可指定打包平台，`--output-dir` 可指定打包目录，`--with-host` 同时安装 Windows 或 macOS 的 Sunshine，macOS 宿主包需在 macOS 上解包。`--check` 报告两个组件的可用情况。脚本与桥接共用发布清单，解包前校验 SHA-256。
- 桥接依次查找环境变量指定路径、随包 `sidecars/`、应用原有的可执行文件与资源目录、缓存目录和系统安装位置。macOS 将组件复制到 `Contents/Resources/sidecars/` 并在签署应用前逐个签名。Windows 发布包使用 `KfrSidecarsDir`，默认目录为 `dist/sidecars`，安装器将其中的组件一并安装。
- 桌面进程连接或刷新已认证的信令时获取 Mesh 配置。找到 EasyTier 后自动启动，退出账号时停止。EasyTier 使用 `--no-tun` 和 `--secure-mode`。Mesh 入站只开放 Apollo 的 TCP 47984、47989、48010 和 UDP 47998、47999、48000，客户端通过本地回环端口转发。建立连接需要引导节点或已知的对端监听地址。
- `set_apollo_host_enabled` 启停托管主机，接收 `enabled` 和可选的 Windows `virtual_display`。配置、配对记录、证书和管理凭据保存在 KenFutRemote 的配置目录内。Windows 在托管目录内运行宿主，并在该目录保留可执行文件、DLL 和运行资源。配对通过已认证的同账号信令转交 PIN，再调用回环上的 `/api/pin`。Sunshine 使用 Basic Auth，Apollo 使用 `/api/login` 返回的 `auth` Cookie。
- `get_assembly_status` 返回 EasyTier、Apollo、最近 30 秒的 `peer_caps`、`moonlight_available` 和 `preferred_engine`。`get_preferred_engine` 读取偏好，`set_preferred_engine` 接收 `engine` 并将 `auto`、`apollo_moonlight` 或 `rustdesk` 存入本地配置。`peer_count` 统计 EasyTier 进程配置的引导节点。桥接退出时停止两个托管进程。
- 控制与观看会话读取对端缓存的 `apollo_ready`。Moonlight 优先使用 LAN 发现缓存中同一网段的对端地址，其次将 EasyTier `mesh_ipv4` 的 GameStream 端口转发至回环。客户端证书、RSA 私钥和配对后的主机证书保存在用户配置目录的 `moonlight/` 下。`auto` 在 Apollo 不可用或首帧建立失败时连接 RustDesk，并通过会话统计、`quality` 和 `route_changed` 提供 `engine_fallback_reason`。`apollo_moonlight` 在连接失败时显示具体原因并结束会话。文件、终端和端口转发继续使用 RustDesk。
- Moonlight 每进程支持一个媒体会话。macOS 的视频回调接收 H.264 或 HEVC Annex-B 数据。Windows 通过显存解码器接收 H.264 和 H.265，通过 FFmpeg D3D11VA 接收显式选用的 AV1 Main 8 位视频。三种编码都通过 D3D11 共享句柄进入同一个播放入口，像素始终留在 GPU。控制会话通过二进制批量输入及 `send_gamepad_event` 传送操作。
- 两端的「设置 → 串流」可选择优先引擎、查看组件状态、下载缺失组件并启停已安装的 Apollo/Sunshine 宿主。`install_assembly_components` 通过 `assembly_install_progress` 推送阶段、百分比和提示，完成后返回与 `get_assembly_status` 相同的状态。当前登录状态已有 Mesh 配置时会启动 EasyTier。「连接质量」与控制栏提示显示当前引擎和自动回退原因。
- EasyTier 按 100 递增检查 10000 至 16900 的端口偏移量。六个 TCP 和 UDP 回环端口均可绑定时选用该偏移量。同一 Mesh 对端的转发进程仍运行时复用已选端口。Moonlight 使用同一偏移量连接 RTSP 和协商后的 UDP 端口。
- `kfr-moonlight` 编译 vendored Moonlight C、ENet 和 nanors。macOS 使用 SDK 的 Expat 与 Homebrew/OpenSSL，Linux 使用系统 OpenSSL 与 Expat 开发库，Windows vcpkg 安装 `openssl` 和 `expat`。

## 平台能力与路线

- **Windows**：桌面态进程内采集/编码/渲染与 `WDA_EXCLUDEFROMCAPTURE` 防窥隐私屏；`kfrd` 服务态负责 Session 0 活动控制台会话进程拉起（`WTSQueryUserToken`/`CreateProcessAsUserW`/`OpenInputDesktop`/`SetThreadDesktop`/`SendSAS`）、隐私屏 helper 托管与本地 IPC（服务态自身不采集桌面画面，IddCx 虚拟屏驱动分发待后续版本接入）。
- **macOS**：ScreenCaptureKit/VideoToolbox 采集编码、TCC 权限引导、`CGVirtualDisplay` 运行期虚拟屏（主队列 `CFRelease`）及通过 `:52888` 远控开关与本地 IPC 调用。
- **物理主机身份**：Windows `%LOCALAPPDATA%` 与 macOS `~/Library/Application Support` 下唯一状态根，读取失败/损坏即显式报错，不静默回退。
- **防止本机休眠**：「关闭」仅在会话期间保持唤醒，「始终」在应用运行期间保持唤醒，「仅接通电源」在系统切换到电池供电时释放休眠限制。macOS 原有的布尔设置分别映射到「关闭」与「始终」，Windows 保留原有的默认唤醒行为。
- **macOS 屏幕录制**：在系统设置授权后重启应用，才能在客户端启用远程协助、允许同账号控制或启动托管宿主。

## 历史遗留（已移除）

- M1 的 Apollo / Sunshine attach、`kfr-daemon --attach`、`quic_bridge`、`:52889` 媒体端口均已删除。
- 旧 ABI `kfr_media_*` 已改名为 `kfr_core_media_*`；旧 JSON 的 `gamestream_port` 仅由 serde alias 兼容。

## 构建与验证

~~~bash
cargo check --workspace
cargo test --workspace
cargo test -p kfr-server --test relay_uni_datagram   # Relay 单向流 + DATAGRAM
cargo test -p kfr-server --test relay_media_e2e     # host → relay → client 媒体级 E2E
swift build --package-path apps/macos
~~~

Windows 驱动、IddCx 虚拟屏与系统会话能力按平台里程碑单独验证；macOS/Windows 原生壳只在各自平台构建。
