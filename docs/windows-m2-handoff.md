# KenFutRemote M2 Windows Adaptation Handoff

> **Target**: `apps/windows` (WinUI 3 + Independent DirectFlip Win32 `HWND` + Intel Arc B580 / D3D11VA / QuickSync / NVENC / AMF)
> **Shared Core Baseline**: `main` branch — `crates/kfr-core` (`kfr_core.dll` ABI v1), `crates/kfr-daemon` (`kfrd.exe`), `crates/kfr-server` (`kfrs.exe`), `crates/kfr-cli` (`kfr-cli.exe`), `crates/kfr-auth`, `crates/kfr-protocol`.
> **License**: `AGPL-3.0-only` (keep tracked code and public docs free of closed-source product names).

---

## 1. What Is Already Complete & Verified on `main`

- **Rust Workspace (`100/100` unit + integration tests, `-D warnings` clean)**:
  - **`kfr-auth`**: Shared pure-Rust Argon2id PHC hashing/verification (`19 MiB / t=2 / p=1`, random 16-byte salt, constant-time `DUMMY_HASH` anti-enumeration defense, bounded verification cost).
  - **`kfr-server` (`kfrs`)**: Multi-tenant SQLite + `axum` HTTP signaling + `quinn` BBR single-port QUIC relay; `POST /api/v1/users` auto-hashes plaintext passwords via Argon2id; `POST /api/v1/auth/login` verifies credentials with isolated `login_password_workers` semaphore preventing operator starvation; Release RSS ~7.4 MiB.
  - **`kfr-core` (`kfr_core.dll` / `libkfr_core.dylib`)**:
    - All 15 existing Windows C ABI v1 exports **100% preserved** (`kfr_stream.h`).
    - Hardened enum & capture bounds validation (`1..=240 FPS`, `1_000..=500_000 kbps`) + session-scoped capture update/disconnect exports.
    - Real `regex-automata` GPU + OS policy engine (`config/kfr-policy.default.json`) with Intel Arc B580 (`165 FPS` full AV1/HEVC444), Apple M3/M4 (`240 FPS` decode-only AV1 vs host HEVC), and modern 240Hz default fallback.
    - Opt-in structured diagnostics & rotating JSONL recorder (`src/diagnostics.rs`, **OFF by default**, mandatory credential/token/passcode/`ticket_id`/`$argon2id$` redaction, `HardwareDiagnosticSnapshot` export).
    - 11-timestamp 6-stage telemetry attribution (`P50/P90/P95/P99` + `JankCause`).
    - Pure-Rust RFC 5389 STUN Binding Request/XOR-MAPPED-ADDRESS codec + P2P candidate ranker (`LAN > WireGuard/Tailscale/EasyTier Mesh (100.64.0.0/10) > Direct IPv6 > STUN IPv4 > Domestic Relay > TLS-443`).
    - Remote Terminal (`KFR_IN_MUX=1` anti-nesting guard) & Port Forward Registry (hard `:47990` Apollo admin HTTPS blocklist).
    - Offer/Pull lazy-materialized clipboard (`attempt_id` retry protection) & IEEE CRC32 resumable chunked file transfer.
  - **`kfr-daemon` (`kfrd`)**:
    - Live **UDP `:52888` LAN Direct IP** QUIC/TLS 1.3 bootstrap server & client (`ALPN b"kfr-lan-direct-v1"`), SPKI SHA-256 TOFU pinning (`TofuPinStore` atomic JSON persistence), Argon2id 6-digit passcode + 5-attempt/30s lockout, 32-connection admission cap, graceful drain, and `KFR_LAN_DIRECT_PASSCODE` env support (zero argv leakage).
    - Live **QUIC Sidecar (`ALPN b"kfr-sidecar-v1"`)** lazy Offer/Pull clipboard & resumable CRC32 chunked file transfer (verified with mid-transfer disconnect + bitmap resume integration test).
    - Live **QUIC TCP Port Forwarding (`ALPN b"kfr-portfwd-v1"`)** with strict `:47990` blocklist on both peers and connection-closure teardown.
    - Host single-instance `SessionSupervisor` (heartbeat lease + conflict codes) + `McpObserveGuard` (`generation_id` + `human_override_active` guardrail) + transactional `DisplayTransaction` reverse-order privacy-screen/audio rollback.
  - **`kfr-cli`**: Deterministic `--json` envelopes for `status`, `device`, `term` (`KFR_IN_MUX=1`), `mcp-observe`, plus new bounded-stdin M2 subcommands `diag-redact`, `p2p-rank`, and `port-check <port>`.
- **macOS Shell (`apps/macos`)**:
  - Dynamically loads bundled `Contents/Frameworks/libkfr_core.dylib` + `Contents/MacOS/kfrd` (mirroring Windows `kfr_core.dll`).
  - Uses off-main-thread `CAMetalDisplayLink` + FP16 zero-copy NV12 (`420v`) + triple-buffered GPU backpressure (`1440p@240 FPS`: 0.7% M4 CPU, 0.23ms GPU, 0 drops, 104 MiB flat RAM).
  - Settings 5th tab **「诊断与日志」** (opt-in verbose/perf logging toggles, live GPU/VideoToolbox HW table, 1-click redacted JSON bundle export), collapsible **「性能 OSD」**, consumer + pro `:52888` **「远程协助」**, and native macOS privacy screen + CoreAudio mute controller.

---

## 2. Exact New `kfr_core.dll` C ABI Exports to Bind in Windows (`apps/windows/Bridge/KfrCoreBridge.cs`)

All declarations match `crates/kfr-core/native/include/kfr_stream.h`. Existing symbols are unchanged; add these `[LibraryImport("kfr_core")]` bindings:

```csharp
[LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_update_capture_for_session", StringMarshalling = StringMarshalling.Utf8)]
public static partial int ControllerUpdateCaptureForSession(
    IntPtr handle, string sessionId, byte codecCode, uint width, uint height,
    ushort fps, uint bitrateKbps, byte chromaCode, byte hdr10);

[LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_disconnect_for_session", StringMarshalling = StringMarshalling.Utf8)]
public static partial int ControllerDisconnectForSession(IntPtr handle, string sessionId);

[LibraryImport("kfr_core", EntryPoint = "kfr_core_clamp_video_packet_size_checked")]
public static partial int ClampVideoPacketSizeChecked(byte tierCode, ushort requestedSize);

// Free returned UTF-8 pointers with KfrStreamNative.StringFree(ptr).
[LibraryImport("kfr_core", EntryPoint = "kfr_core_diagnostics_redact_json", StringMarshalling = StringMarshalling.Utf8)]
public static partial IntPtr DiagnosticsRedactJson(string inputUtf8);

[LibraryImport("kfr_core", EntryPoint = "kfr_core_rank_candidates_json", StringMarshalling = StringMarshalling.Utf8)]
public static partial IntPtr RankCandidatesJson(string candidatesJson);

// Returns: 0=capture, 1=encode, 2=transport, 3=decode, 4=render, 5=frame_loss
[LibraryImport("kfr_core", EntryPoint = "kfr_core_telemetry_classify_jank")]
public static partial byte TelemetryClassifyJank(
    ulong captureUs, ulong encodeUs, ulong networkUs, ulong jitterUs,
    ulong decodeUs, ulong renderUs, uint droppedBefore);

// Returns: 0=valid, -1=port 0, -2=forbidden Apollo admin HTTPS (47990)
[LibraryImport("kfr_core", EntryPoint = "kfr_core_port_forward_validate")]
public static partial int PortForwardValidate(ushort remotePort);
```

### Recommended Windows `Bridge` Hardening (from Independent Codex Review)
- Wrap `_handle` in a `SafeHandle` inside `RustCoreControllerClient` so `Dispose()` cannot race active P/Invoke calls.
- Switch `BeginLocalSession` / `UpdateCaptureSettings` / `Disconnect` to the new session-scoped `ControllerUpdateCaptureForSession` and `ControllerDisconnectForSession`, and check return codes (`0` = ok, `-4` = inactive/mismatched session, `-5` = invalid enum, `-6` = out-of-range capture settings).
- Raise Windows UI frame-rate and bitrate caps to **`240 FPS`** (`[60, 120, 144, 165, 240]`) and **`500 Mbps` (`500_000 kbps`)** to match macOS and `kfr-core` (`c_api.rs` now accepts `1..=240 FPS` and `1_000..=500_000 kbps`).

---

## 3. Windows M2 Feature Adaptation Checklist

1. **Bundle `kfr_core.dll` & `kfrd.exe` alongside WinUI 3 output**:
   - Build `cargo build --release -p kfr-core -p kfr-daemon --bin kfrd` and copy `kfr_core.dll` + `kfrd.exe` next to `KenFutRemote.WinUI.exe`.
2. **Wire Live `:52888` LAN Direct IP + Consumer/Pro Remote Assist UI** (matching `apps/macos/Sources/KenFutRemoteMac/Views/RemoteAssistView.swift`):
   - Card 1: Local 9-digit Assist ID + Passcode policy menu (`仅临时验证码` / `仅自定义验证码` / `同时使用两种验证码`) + `复制并分享`.
   - Card 2: Partner ID + Decentralized **LAN Direct IP (`:52888`)** tab invoking `kfrd.exe --lan-direct-connect <IP:52888> --platform windows [--lan-direct-pin <HEX>]` with `KFR_LAN_DIRECT_PASSCODE` passed via `ProcessStartInfo.Environment` (never in argv!).
   - Persist TOFU SPKI fingerprints in `%LOCALAPPDATA%\KenFutRemote\lan-direct-pins.json` (or `TofuPinStore` via `--lan-direct-pin-store`) and surface an explicit security warning dialog on `SPKI mismatch`.
   - **Real Mac ↔ Windows B580 LAN Test**:
     ```powershell
     $env:KFR_LAN_DIRECT_PASSCODE="001234"
     .\target\release\kfrd.exe --lan-direct-bind 0.0.0.0:52888 --lan-direct-cert cert.pem --lan-direct-key key.pem --skip-host-check
     ```
     Then connect from macOS `KenFutRemote.app` → 「开始协助 / 局域网直连」 using Windows LAN IP `:52888`!
3. **Add Opt-In Diagnostics & Logging Tab (Settings Tab 5: 「诊断与日志」)**:
   - Keep verbose logging & 2Hz perf recording **OFF by default** (zero disk I/O / zero DirectFlip interference).
   - Reuse existing `apps/windows/Diagnostics/IntelGpuDiagnostics.cs` (DXGI adapter LUID, VRAM, QSV/NVENC/AMF capabilities, DirectFlip/Tearing status) + `kfr_core.dll`'s `EvaluateGpuPolicy` + `DiagnosticsRedactJson`.
   - Write rotating JSONL logs under `%LOCALAPPDATA%\KenFutRemote\Logs\kfr-windows.jsonl` (4 MiB × 3 files) and provide a 1-click **「导出脱敏诊断包」** button exporting the same `schemaVersion: 1` JSON bundle structure as macOS (`HardwareProfileSnapshot` + `recentPerfSamples` + `recentLogs`) so any user with unseen Intel/NVIDIA/AMD GPUs can attach one redacted report.
4. **Collapsible 6-Stage Telemetry OSD (`StreamSessionWindow` & `DirectFlipStreamWindow`)**:
   - Keep default `DirectFlip` window completely unobstructed; add a toggleable OSD calling `KfrStreamNative.TelemetryClassifyJank(...)` to display `Capture | Encode | Transport | Decode | Render | FrameLoss` attribution alongside `RenderFps / CaptureFps`.
5. **Sidecar Clipboard & File Transfer (`kfr-sidecar-v1`)**:
   - Connect Windows OLE STA clipboard adapter (`CFSTR_FILEDESCRIPTORW` + `CFSTR_FILECONTENTS` `TYMED_ISTREAM`) to `kfr-daemon`'s live `kfr-sidecar-v1` QUIC channel for lazy `Ctrl+C` → Mac `Cmd+V` zero-eager-upload transfers.
6. **Privacy Screen & Virtual Display**:
   - Keep Windows host virtual display orchestrated via **Apollo + SudoVDA** and wire `kfr-daemon`'s `DisplayTransaction` rollback hooks to `WTS_SESSION_CHANGE` (lock/disconnect/UAC timeout).

---

## 4. Intentionally Deferred Items (Reserved for `/grilling` Before Implementation)

Do **NOT** over-engineer or guess these without user alignment via `/grilling`:
1. **Cross-Machine Live Video Decoder/Transport Integration (`moonlight-common-c` vs native QUIC/RTP media bridge)**: Exact strategy for binding `moonlight-common-c` RTSP/FEC into both `apps/windows` (`D3D11VA`) and `apps/macos` (`VideoToolbox`) and whether LAN Direct `:52888` hands off to Apollo/Sunshine GameStream ports or a native KFR media transport.
2. **WAN P2P Mesh / WireGuard Integration**: Whether to embed a userspace WireGuard / EasyTier core directly inside `kfrd` vs auto-discovering and leveraging the user's existing Tailscale / EasyTier / IPv6 interfaces + self-hosted domestic relay (DERP/QUIC/TLS-443).
3. **macOS User-Space Virtual Display (`CGVirtualDisplay`)**: Deferred to M2.5/M3 after real cross-machine Windows ↔ macOS streaming is verified, avoiding early macOS private-framework churn.
4. **Sidecar Multi-GB Binary Chunk Framing**: Current `kfr-sidecar-v1` uses bounded JSON + CRC32 (verified cleanly for M2); upgrading chunk payloads from JSON byte arrays to length-prefixed binary frames is a dedicated M2.5 throughput pass.
5. **Cross-Process `kfr-daemon` Local IPC Wire Format**: Named Pipe (Windows) / Unix Domain Socket (macOS) schema connecting `kfr-cli` (`status`, `device`, `term`, `mcp-observe`) and native UI shells to a running `kfrd` service.
