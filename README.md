# KenFutRemote

<img src="assets/branding/logo.svg" width="96" alt="KenFutRemote">

> Pure-native, ultra-low-latency open-source remote desktop & game streaming platform (no WebView / Electron).  
> 纯原生、真满帧、双向（Windows + macOS）的开源全能远程桌面与串流平台（AGPL-3.0）。

## Highlights

- **Bidirectional Windows + macOS Hosts & Clients**:
  - **Host (`kfr-core` unified `:52888`)**: In-process capture/encode/transport on both Windows (D3D11 + NVENC/AMF/QSV/WMF, H.264/HEVC/AV1) and macOS (`ScreenCaptureKit` + `VideoToolbox` + `CGEvent/IOHID`, H.264/HEVC/AV1 hardware decode); both hosts currently encode proven 4:2:0 8-bit SDR streams (macOS client includes a 10-bit P010 Metal render path). One QUIC port, one TLS 1.3 certificate, ALPN-multiplexed auth (`kfr-lan-direct-v1`), E2EE media (`kfr-media-v1`), Sidecar (`kfr-sidecar-v1`), and TCP port forwarding (`kfr-portfwd-v1`). `kfr-daemon` (`kfrd`) provides service-mode `:52888` auth/control hosting, Windows Session 0 desktop/SAS/privacy screen helpers, macOS `CGVirtualDisplay` control, and caller-authenticated local IPC.
  - **Shared Rust Core (`kfr-core`) + Authentic Native UI Shells (`apps/macos`, `apps/windows`)**: All networking, pairing, signaling, session state, and streaming FFI live in Rust. macOS uses pure **SwiftUI + AppKit + dedicated `CAMetalLayer`**; Windows uses **WinUI 3** for the main app shell and an independent **Win32 `HWND` + D3D11 `FLIP_DISCARD`** stream window to preserve DirectFlip zero-latency.
- **Self-Hosted Server (`kfrs`)** — One binary runs RustDesk-compatible rendezvous and TCP relay, an SQLite-backed account and device API, and the `/admin` entry point. [Server setup and API behavior](docs/architecture.md#kfrs-server)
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
│   └── 0001_init_kfrs.sql         # Unified server SQLite schema
├── docs/
│   └── architecture.md            # System architecture & protocol specification
├── crates/
│   └── kfr-server/                # RustDesk rendezvous, TCP relay, HTTP API and CLI
├── apps/
│   ├── macos/                     # Native SwiftUI + AppKit + dedicated MetalLayer shell (Swift 6)
│   └── windows/                   # Native WinUI 3 main shell + independent DirectFlip HWND seam
└── examples/
    └── d3d11-overlay/             # Standalone Windows D3D11 Flip-Model same-swapchain prototype
```

## Quick Verification

`kfrs` requires Rust 1.88 or later and a native C build toolchain for SQLite and libsodium.

```bash
# Unified server
cargo clippy -p kfr-server --all-targets -- -D warnings
cargo test --workspace

# Prepare native codec dependencies (sets VCPKG_ROOT; on Windows run from Git Bash or set VCPKG_ROOT manually)
eval "$(./scripts/setup-vcpkg-prebuilt.sh)"

# Engine crates (all share root target/ automatically)
cargo test --locked --manifest-path engine/kfr-moonlight/Cargo.toml
cargo test --locked --manifest-path engine/rustdesk/Cargo.toml --lib --features kfr-embedded kfr_
cargo test --locked --manifest-path engine/kfr-rd-bridge/Cargo.toml

# macOS native SwiftUI + Metal shell (requires macOS / Swift 6)
swift build --package-path apps/macos

# Build the macOS app bundle with appearance-aware icons (requires Xcode 26 or later)
./scripts/build-macos.sh
open apps/macos/.build/KenFutRemote.app

# Prune superseded build hashes (>3 days old, keeping latest 2 per crate/role)
python3 scripts/prune-build-cache.py --dry-run
python3 scripts/prune-build-cache.py
```

All Rust workspaces (`kfr-server`, `kfr-moonlight`, `rustdesk`, `kfr-rd-bridge`) share the single repository-root `target/` directory with third-party dev debuginfo disabled (`debug = 0`), first-party line tables only (`debug = "line-tables-only"`), and stripped release symbols (`strip = "symbols"`). Avoid routine `cargo clean` to prevent unnecessary rebuilds and SSD writes; use `python3 scripts/prune-build-cache.py` to remove only stale hashes.

## License

KenFutRemote is licensed under the **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)**. See [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) for details.
