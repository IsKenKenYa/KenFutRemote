# CLAUDE.md — KenFutRemote 架构红线与工程规范

> 本文件与根目录 `AGENTS.md` 保持完全同步，所有 AI Agents（Claude Code / Codex / Gemini / Subagents）在编写或修改代码前必须先完整阅读并遵守 `AGENTS.md`。

核心要点速查（完整条款以根目录 `AGENTS.md` 为准）：
1. **单文件行数**：允许超过 500 行，推荐 ≤ 1000 行，硬上限 ≤ 1500 行；UI 保持薄壳，业务状态、配对与持久化全部下沉至 `crates/kfr-core`。
2. **单一路径与 Fail-Fast**：唯一数据根目录（`kfr-state.json` + `identity/`），严禁跨目录静默回退或吞掉异常。
3. **单端口 `:52888` 多路复用**：同一 UDP `:52888` 端点与同一 TLS 1.3 证书同时承载 `kfr-lan-direct-v1` 与 `kfr-media-v1`，废除 `:52889` 与默认用户态 `kfrd` 子进程。
4. **一次配对、永久免码**：区分永久配对（`PublicKeyAuth` 免码直连）与一次性远程协助（`PasscodeAuth`）。
5. **单一渲染组件与无死代码**：本地预览与远端串流共用同一套 GPU 渲染组件，淘汰文件在同一提交用 `git rm` 清理。
6. **Rust / Tokio 与日志纪律**：生产代码禁 `unwrap()`、禁异步内 `block_on()` / 跨 `.await` 持锁、热路径日志限频并强制脱敏、状态探测走原生 API。
7. **真实测试与提交卫生**：显式 `git add <path>`，禁止 mock 伪造测试，测试结束后清理全部临时进程和文件。
