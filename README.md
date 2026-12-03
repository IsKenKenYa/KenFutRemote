# KenFutRemote

<img src="assets/branding/logo.svg" width="96" alt="KenFutRemote">

> Pure-native, ultra-low-latency open-source remote desktop & game streaming platform (no WebView / Electron).  
> 纯原生、真满帧、双向（Windows + macOS）的开源全能远程桌面与串流平台（AGPL-3.0）。

## Highlights

- **Bidirectional Windows + macOS Hosts & Clients**:
  - **Host (`kfr-core` unified `:52888`)**: In-process capture/encode/transport on both Windows (D3D11 + NVENC/AMF/QSV/WMF, H.264/HEVC/AV1, HDR10 + 4:4:4) and macOS (`ScreenCaptureKit` + `VideoToolbox` + `CGEvent/IOHID`); one QUIC port, one TLS 1.3 certificate, ALPN-multiplexed auth (`kfr-lan-direct-v1`) and E2EE media (`kfr-media-v1`). `kfr-daemon` only provides LAN Direct bootstrap, Sidecar, port mapping and local IPC — the M1 Apollo/Sunshine attach path has been removed.
  - **Shared Rust Core (`kfr-core`) + Authentic Native UI Shells (`apps/macos`, `apps/windows`)**: All networking, pairing, signaling, session state, and streaming FFI live in Rust. macOS uses pure **SwiftUI + AppKit + dedicated `CAMetalLayer`**; Windows uses **WinUI 3** for the main app shell and an independent **Win32 `HWND` + D3D11 `FLIP_DISCARD`** stream window to preserve DirectFlip zero-latency.
- **Self-Hostable Multi-Tenant & Friend-Sharing Rust Server (`kfr-server`)**:
  - Single Rust binary (`kfrs`) built on **`axum` + `sqlx` (SQLite persistence, PostgreSQL-portable schema) + `quinn` (BBR QUIC `DATAGRAM` relay)**.
  - Native `Tenant → User → Device (Owner) → DeviceShare (Friend ACL & relay bandwidth cap)` isolation from Day 1, with `/admin` reserved for an embedded TypeScript SPA (`web-admin/`).
- **Lean M1 Backbone, Clean M2+ Extension Seams**:
  - M1 focuses strictly on the core loop: device registration, friend-sharing ACL, P2P candidate exchange, zero-HOL-blocking QUIC relay, and native host/client streaming.
  - M2+ capabilities (delayed-materialization file clipboard, resumable file transfer, remote terminal, TCP port mapping, 11-timestamp 6-stage telemetry, GPU fallback policies, WAN obfuscation & port hopping, LAN Direct `:52888`, privacy screen & virtual displays) are pre-organized into clean placeholder directories without premature bloat.

## Workspace Layout (Monorepo)

```text
KenFutRemote/
├── Cargo.toml                     # Virtual Cargo workspace (AGPL-3.0-only, MSRV 1.88)
├── THIRD_PARTY_NOTICES.md         # Open-source license & GPLv3 §13 / AGPLv3 §13 notices
├── config/
│   └── kfr-policy.default.json    # Default GPU/platform capability fallback policy (M2+)
├── migrations/
│   └── 0001_init_multi_tenant.sql # SQLite / PostgreSQL-portable multi-tenant & ACL schema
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
├── web-admin/                     # Reserved Vite SPA admin console (embedded via rust-embed in M2+)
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
