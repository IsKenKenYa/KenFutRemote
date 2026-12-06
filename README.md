# KenFutRemote

<img src="assets/branding/logo.svg" width="96" alt="KenFutRemote">

> Pure-native, ultra-low-latency open-source remote desktop & game streaming platform (no WebView / Electron).  
> 纯原生、真满帧、双向（Windows + macOS）的开源全能远程桌面与串流平台（AGPL-3.0）。

## Highlights

- **Bidirectional Windows + macOS Hosts & Clients**:
  - **Host (`kfr-core` unified `:52888`)**: In-process capture/encode/transport on both Windows (D3D11 + NVENC/AMF/QSV/WMF, H.264/HEVC/AV1) and macOS (`ScreenCaptureKit` + `VideoToolbox` + `CGEvent/IOHID`, H.264/HEVC/AV1 hardware decode); both hosts currently encode proven 4:2:0 8-bit SDR streams (macOS client includes a 10-bit P010 Metal render path). One QUIC port, one TLS 1.3 certificate, ALPN-multiplexed auth (`kfr-lan-direct-v1`), E2EE media (`kfr-media-v1`), Sidecar (`kfr-sidecar-v1`), and TCP port forwarding (`kfr-portfwd-v1`). `kfr-daemon` (`kfrd`) provides service-mode `:52888` auth/control hosting, Windows Session 0 desktop/SAS/privacy screen helpers, macOS `CGVirtualDisplay` control, and caller-authenticated local IPC.
  - **Shared Rust Core (`kfr-core`) + Authentic Native UI Shells (`apps/macos`, `apps/windows`)**: All networking, pairing, signaling, session state, and streaming FFI live in Rust. macOS uses pure **SwiftUI + AppKit + dedicated `CAMetalLayer`**; Windows uses **WinUI 3** for the main app shell and an independent **Win32 `HWND` + D3D11 `FLIP_DISCARD`** stream window to preserve DirectFlip zero-latency.
- **Self-Hostable Multi-Tenant & Friend-Sharing Rust Server (`kfr-server`)**:
  - Single Rust binary (`kfrs`) built on **`axum` + `sqlx` (SQLite WAL persistence) + `quinn` (BBR QUIC `DATAGRAM` relay)**.
  - Native `Tenant → User → Device (Owner) → DeviceShare (Friend ACL & relay bandwidth cap)` isolation, cloud Address Book (`alias`/`group`/`tags`/`favorite`), RFC 6238 TOTP 2FA, trusted device revocation with security audit logs, per-session token-bucket relay rate limiting & idle GC, and an embedded zero-dependency `/admin` management console (`web-admin/index.html`).
  - Core-ready server & transport building blocks (ready in Rust crates, pending full production client wiring): multi-node relay catalog (`/api/v1/relay/nodes`), L3 TCP/TLS 443 fallback tunnel (`--tls-fallback-bind`), and cross-NAT STUN UDP hole punching (`run_udp_hole_punch`).
- **Complete Core + Native Collaborative Extensions**:
  - Production transport path: **L1 LAN / Mesh Direct (`:52888`) + L2 BBR QUIC Relay** with automatic ticket fallback, device registration, friend-sharing ACL, and native host/client streaming.
  - Built-in extensions mounted on `:52888`: delayed-materialization file clipboard (`materializer.rs`), dual-pane chunked file browser (`browser.rs`), cross-platform real PTY terminal (`pty.rs`), authenticated TCP port forwarding (`kfr-portfwd-v1`), 11-timestamp 6-stage telemetry HUD, diagnostic GPU policy checks, Windows desktop privacy screen (`WDA_EXCLUDEFROMCAPTURE`) & macOS `CGVirtualDisplay` virtual display (Windows IDD virtual display driver distribution is pending).

## Workspace Layout (Monorepo)

```text
KenFutRemote/
├── Cargo.toml                     # Virtual Cargo workspace (AGPL-3.0-only, MSRV 1.88)
├── THIRD_PARTY_NOTICES.md         # Open-source license & GPLv3 §13 / AGPLv3 §13 notices
├── config/
│   └── kfr-policy.default.json    # Default GPU/platform capability fallback policy (M2+)
├── migrations/
│   ├── 0001_init_multi_tenant.sql      # Multi-tenant, users, devices & friend-share ACL schema
│   └── 0002_address_book_totp_audit.sql # Address book, RFC 6238 TOTP 2FA & security audit logs
├── docs/
│   └── architecture.md            # System architecture & protocol specification
├── crates/
│   ├── kfr-protocol/              # Shared M1 wire models + M2+ extension placeholders
│   ├── kfr-core/                  # Shared client Rust core + minimal C ABI (`kfr_stream.h`)
│   ├── kfr-server/                # axum + sqlx(SQLite) + quinn(BBR) signaling & relay (`kfrs`)
│   ├── kfr-daemon/                # LAN Direct bootstrap + Sidecar + port mapping + local IPC (`kfrd`)
│   └── kfr-cli/                   # Deterministic `--json` CLI & `KFR_IN_MUX=1` guard (`kfr-cli`)
├── apps/
│   ├── macos/                     # Native SwiftUI + AppKit + dedicated MetalLayer shell (Swift 6)
│   └── windows/                   # Native WinUI 3 main shell + independent DirectFlip HWND seam
├── web-admin/                     # Zero-dependency embedded `/admin` console (`index.html`, built into `kfrs`)
└── examples/
    └── d3d11-overlay/             # Standalone Windows D3D11 Flip-Model same-swapchain prototype
```

## Quick Verification

构建前置条件：Rust 1.88 及以上，以及 CMake（`kfr-core` 通过 `audiopus_sys` 在构建期编译内置的 libopus 源码，用于 48 kHz 立体声 Opus 音频编码）。

```bash
# Rust workspace (protocol, core + C ABI stub, server + SQLite + BBR QUIC relay, daemon, cli)
cargo test --workspace

# macOS native SwiftUI + Metal shell (requires macOS / Swift 6)
swift build --package-path apps/macos

# Build the macOS app bundle with appearance-aware icons (requires Xcode 26 or later)
./scripts/build-macos.sh
open apps/macos/.build/KenFutRemote.app
```

## License

KenFutRemote is licensed under the **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)**. See [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) for details.
