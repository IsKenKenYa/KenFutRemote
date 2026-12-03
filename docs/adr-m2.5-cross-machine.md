# ADR: KenFutRemote M2.5 / M3 Cross-Machine Architecture & Security Baseline

> **Status**: Superseded by the unified single-port `:52888` architecture (M3). Historical decisions below are retained for context; current behavior is documented in `docs/architecture.md`.
> **Scope**: Bidirectional Windows (WinUI 3 + D3D11/WMF) ↔ macOS (SwiftUI + Metal/VideoToolbox), Shared Rust Core (`kfr-core`), Host Daemon (`kfr-daemon`), and Multi-Tenant Server (`kfr-server`).
> **License**: `AGPL-3.0-only`

## Locked Decisions (Q1–Q14)

1. **Native All-in-One KFR Media Stack First (Q1, Q7)**
   - Primary cross-machine path is a self-contained KFR media stack requiring **zero third-party host installation** (Windows + macOS symmetric out of the box), absorbing design lessons from Apollo, Sunshine, MiniRTC, CrossDesk, and RustDesk. External Apollo/Sunshine remains an optional advanced backend.
   - **Language Boundary**: Rust (`kfr-core`, `kfr-daemon`, `kfr-server`) owns networking, QUIC, cryptography, session state machine, policy evaluation, and scheduling; concise C++/ObjC++ (`crates/kfr-core/native/`) owns zero-copy GPU codec & presentation (Windows Media Foundation QSV/NVENC/AMF + D3D11 `FLIP_DISCARD`; macOS `ScreenCaptureKit` + `VideoToolbox` + `Metal`).
2. **Single-QUIC Unified Transport (Q6, Q11, Q12)**
   - One QUIC connection (`quinn` + BBR + TLS 1.3, shared identically across LAN Direct and Relay):
     - **Control Bi-Stream**: capability negotiation (`HEVC → AV1 → H.264`, default 4:2:0 8-bit, opt-in HEVC 4:4:4 / HDR10 / AV1, static-desktop 1–5 FPS power saving up to 240 FPS / 500 Mbps), runtime `CaptureSettingRequest`, IDR requests.
     - **Per-Frame Uni-Streams**: compact binary frame header + raw Annex-B H.264/HEVC or AV1 OBU payload; stale non-IDR frames cancel via `RESET_STREAM` (zero cross-frame HOL blocking).
     - **RFC 9221 `QUIC DATAGRAM`**: absolute & relative mouse input, keyboard events (with toggleable `Ctrl ↔ Cmd` mapping), 48 kHz stereo Opus audio frames, and clock sync.
3. **Zero-Friction Decentralized Security & Certificate Model (Q2, Q8, Q13)**
   - **Zero OS Root CA Installation**: `kfrd` silently generates and persists an Ed25519 device identity + self-signed TLS 1.3 certificate in app data on first launch.
   - **No Forced Login Wall**: LAN Direct `:52888` works completely offline, while enforcing strict authentication: explicit opt-in incoming control + Argon2id 6-digit passcode + 5-attempt/30s lockout + fail-closed TLS 1.3 SPKI SHA-256 TOFU pinning + hard alert on fingerprint change.
   - Same-account devices receive verified public keys via `kfr-server` automatically.
4. **Local IPC & Dual-Mode `kfrd` Supervision (Q2, Q4, Q10)**
   - OS-native local IPC (**Windows Named Pipe `\\.\pipe\kfr-daemon`** + **macOS/Linux Unix Domain Socket**) carrying length-prefixed JSON-RPC for UI live passcode/listener sync, `kfr-cli --json`, and MCP human-override guardrails.
   - Default user-mode `kfrd` auto-managed by the UI shell (zero UAC prompt out of the box), plus optional installer/settings elevation to install as an unattended OS service (Windows Service Session 0 / macOS LaunchDaemon) for reboot/lockscreen/UAC continuity.
5. **`kfr-server` Accounts, WAN Path & E2EE Blind Relay (Q3, Q9, Q13)**
   - Lightweight no-TUN path first (`LAN > existing Tailscale/WireGuard/EasyTier 100.64.0.0/10 > IPv6 > RFC 5389 STUN > self-hosted kfr-server QUIC / TLS-443`), with clean extension seam for optional built-in userspace Mesh later.
   - `kfr-server` enforces Argon2id account auth (admin/invite registration + `--allow-public-register` flag), short-lived Access Token + revocable hashed Refresh Token (stored via Windows DPAPI / macOS Keychain), Ed25519 device registration, and inner-layer E2EE (X25519 + HKDF-SHA256 + ChaCha20-Poly1305 / AES-256-GCM) so relay nodes forward opaque ciphertext only.
6. **Delivery Order (Q5, Q14)**
   - **Milestone A**: Persistent auto-TLS identity + Named Pipe/UDS IPC + App-managed `kfrd :52888` listener & live passcode sync.
   - **Milestone B**: Single-QUIC `kfr-media-v1` protocol + Windows WMF hardware zero-copy H.264/HEVC/AV1 codec + input/audio loop.
   - **Milestone C**: `kfr-server` token/invite/device auth + E2EE blind relay + Windows DPAPI login UI + opt-in Windows Service installer.
   - Deferred until cross-machine streaming is stable: Sidecar multi-GB binary chunk framing and macOS `CGVirtualDisplay`.
