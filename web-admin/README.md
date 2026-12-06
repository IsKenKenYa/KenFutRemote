# KenFutRemote Web Admin

零构建链、零外部运行时依赖的单文件管理控制台（`index.html`），已在编译期直接内嵌至 `kfrs`（`crates/kfr-server/src/extensions/web_admin.rs`）并挂载于 `GET /admin`。

支持能力：
- 查看注册用户数、设备列表、好友共享授权列表与最近安全审计日志
- 实时监控活跃 Relay 中转会话数、等待配对槽位、转发流量与空闲回收计数
- 管理员一键踢出指定活跃中转会话或吊销设备（受 `--admin-token` / `KFR_ADMIN_TOKEN` 鉴权保护）
