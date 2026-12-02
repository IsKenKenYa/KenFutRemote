# AGENTS.md — KenFutRemote 架构红线与工程规范

所有在此仓库工作的 AI Agents（Claude / Codex / Gemini / Subagents）在编写或修改任何代码前，**必须逐条遵守以下规范**。

---

## 铁律 1：模块化规模红线与薄壳 UI
1. **单文件行数红线（LOC Limits）**：
   - 常规模块与视图文件（`.rs` / `.cs` / `.cpp` / `.swift`）：允许超过 500 行，**推荐控制在 1000 行以内，硬上限严禁超过 1500 行**。
   - 顶层应用入口与主窗口壳（`MainWindow.xaml.cs` / `KenFutRemoteApp.swift`）：只做顶层导航装配与生命周期挂载，保持精简清晰。
   - 当单个文件职责混杂或接近 1000 行时，应按清晰职责拆分；禁止无休止地往单一文件末尾堆叠代码。
2. **薄壳 UI 零重复业务逻辑（Thin UI Shell）**：
   - `apps/windows`（WinUI 3）与 `apps/macos`（SwiftUI）只负责视图绑定、平台原生渲染和系统输入输出。
   - 设备列表管理、连接历史、证书生成与校验、配对公钥信任库（`paired_clients` / `trusted_controllers`）、6 位口令校验与配置持久化，**统一由共享的 Rust `crates/kfr-core` 持有**，禁止在 C# 和 Swift 中各自维护独立 JSON 状态文件重复实现。

## 铁律 2：零静默回退（Fail-Fast 与单一状态源）
1. **唯一确定性路径（Single Source of Truth）**：
   - 证书目录（`identity/`）与状态文件（`kfr-state.json`）遵循唯一确定性路径（Windows 为 `%LOCALAPPDATA%\KenFutRemote\`，macOS 为 `~/Library/Application Support/KenFutRemote/`）。
   - 禁止跨目录静默回退（如 `try ProgramData catch LocalAppData`）或静默生成第二套证书、切换备用端口。读取失败或权限异常时立即显式报错并在 UI 给出具体错误码与修复入口。
2. **禁止静默吞错**：禁止空的 `catch {}` 或忽略 IPC / UAC / FFI 返回码。

## 铁律 3：单端口（`:52888`）与单一证书源
1. **单端口 ALPN 多路复用**：
   - 局域网直连（LAN Direct）的认证配对（`ALPN "kfr-lan-direct-v1"`）与加密媒体流/键鼠音频（`ALPN "kfr-media-v1"`），必须复用**同一个 UDP `:52888` QUIC 端口**与**同一个内存 TLS 1.3 `ServerConfig` 证书实例**。
   - 彻底废除 `:52889` 双端口设计，杜绝双进程或双端口证书不一致导致的握手失败。
2. **用户态与系统服务态（`kfrd`）互斥**：
   - 默认用户态由客户端进程内嵌的 `kfr-core` 直接监听 `:52888`，不另起子进程。
   - 当检测到系统服务态 `kfrd` 已接管 `:52888` 时，桌面 UI 不再重复绑定 `:52888`，统一通过本地 IPC 协同。
   - 共享系统目录（如 `C:\ProgramData\KenFutRemote`）创建时显式设置继承 ACL，允许读取公开状态，仅私钥与口令文件限制为服务和所有者访问。

## 铁律 4：无人值守一等公民——一次配对、永久免码
1. **区分【自有/授信设备】与【临时远程协助】**：
   - **首次配对（`pair_permanently = true`）**：通过 6 位验证码校验后，被控端将主控端 Ed25519 公钥写入 `paired_clients`；主控端保存被控端名称、地址与 SPKI 指纹至 `saved_hosts`。
   - **后续无人值守连接**：已配对设备点击连接直接发起 Ed25519 私钥签名握手（`PublicKeyAuth`，含 ±120s 时间窗与防重放 nonce），验签通过立即放行，不弹口令框，即使关闭临时协助也可用；被控端可随时一键撤销。
   - **临时远程协助（`pair_permanently = false`）**：仅限一次性会话，保留 TOFU 指纹校验，不写入 `paired_clients`。

## 铁律 5：单一渲染组件与零死代码残留
1. **统一渲染通道**：Windows 端所有 D3D11 SwapChain (`FLIP_DISCARD`) 与 HLSL 逻辑收敛至 `D3D11VideoSurface`；macOS 端统一收敛至 `MetalStreamView`（`CAMetalDisplayLink` + FP16 NV12）；本地预览与远端串流共用同一渲染组件。
2. **及时清理废弃代码**：重构替换下来的旧文件、空壳页面与废弃存储类必须在同一次提交中使用 `git rm` 彻底删除。

## 铁律 6：Rust / Tokio 并发与日志纪律
1. **错误处理**：生产代码禁止 `unwrap()` / `expect()`（仅测试代码与锁中毒场景允许），优先返回 `Result` 并显式处理。
2. **异步运行时**：禁止在异步上下文中嵌套创建 Tokio 运行时、调用 `Runtime::block_on()`、`std::thread::sleep()` 或跨 `.await` 持锁；阻塞操作使用 `spawn_blocking` 或专用线程。
3. **热路径日志节流**：每帧、每包、每输入事件等高频路径禁止无节流写入 `debug` 及以上级别日志，必须限频或降级为 `trace`；所有导出日志强制自动脱敏凭据、口令与哈希。
4. **原生快速探测**：状态探测（服务、防火墙、端口占用、权限）必须使用原生 OS API 或 Rust 系统调用，严禁派发慢速外部脚本进程阻塞主线程。

## 铁律 7：提交、审查与真实测试纪律
1. **显式路径暂存与可编译提交**：使用 `git add <path>` 显式添加改动文件，禁止盲目 `git add -A`；每次提交保持独立可编译并通过真实测试，禁止使用 mock 或伪造逻辑应付测试。
2. **最小侵入与回归收敛**：优先保持改动聚焦，不顺手重写无关稳定路径；审查意见按实际后果（崩溃、丢数据、安全漏洞、真实缺陷）优先修复，避免为了罕见场景层层叠加复杂状态机。
3. **测试环境卫生**：任何集成测试或校验脚本结束后必须清理启动的后台进程、临时端口与临时目录。
4. **代码与文档规范**：代码 identifier 保持英文原名；注释与界面文案使用清晰直白的中文；严禁在已追踪代码或公开文档中引用闭源产品名称。
