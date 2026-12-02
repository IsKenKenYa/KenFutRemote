# Windows M2.5 Live Cross-Machine Media Wire-Up Guide (`kfr-media-v1` on UDP `:52889`)

> **Goal**: Connect Windows (`DESKTOP-ASUS-TX`) ↔ macOS (`192.168.5.9`) with **live hardware-encoded video + mouse/keyboard** in BOTH directions using the exact same `kfr_media_*` C ABI already implemented and verified in `crates/kfr-core/src/media_c_api.rs` (`kfr_core.dll` / `libkfr_core.dylib`).

## 1. What Is Already Live on `main` (Verified 108/108 Rust + 13/13 macOS)

1. **`kfr-daemon` (`kfrd`)**:
   - `DaemonIpcStatus` now exposes `cert_path` and `key_path` of the auto-generated persistent Ed25519 TLS 1.3 cert.
   - `DaemonIpcRequest::PollAuthorizedSessions` (`{"op": "poll_authorized_sessions"}`) drains newly issued 128-bit `session_id`s whenever a remote peer passes `:52888` Argon2id 6-digit passcode auth.
2. **`kfr-core` (`kfr_core.dll` / `libkfr_core.dylib`) — Live Single-QUIC Media C ABI (`ALPN b"kfr-media-v1"`, UDP `:52889`)**:
   - Host: `kfr_media_host_start`, `kfr_media_host_authorize_session`, `kfr_media_host_send_frame`, `kfr_media_host_stop`.
   - Client: `kfr_media_client_connect`, `kfr_media_client_send_input`, `kfr_media_client_disconnect`.
   - Security: Client verifies TLS 1.3 SPKI SHA-256 TOFU pin BEFORE sending `MediaHello`; Host rejects any unauthorized `session_id` fail-closed; X25519 + ChaCha20-Poly1305 E2EE + 64-packet anti-replay + full-header AAD enabled on every frame & input datagram.
3. **macOS (`apps/macos`) — 100% Wired**:
   - Auto-manages `kfrd :52888` via UDS IPC (`DaemonIpcClient.swift`) + starts `MacRemoteMediaHost` on UDP `:52889` when user turns ON 「允许他人远程协助」 (encoding via `ScreenCaptureKit` → `VideoToolboxAnnexBEncoder`, injecting input via `MacInputInjector`).
   - Connects to remote hosts (like `DESKTOP-ASUS-TX`) on UDP `:52889` via `MacRemoteMediaClient` (`VideoToolboxAnnexBDecoder` → zero-copy `CAMetalDisplayLink` + pointer/keyboard `QUIC DATAGRAM`).
   - Includes macOS Keychain account auth (`AccountAuthClient.swift`) matching Windows DPAPI.

## 2. Windows 3-Step Wire-Up (`apps/windows`)

1. **Firewall**: Allow UDP `:52889` (Private profile) alongside UDP `:52888` in `scripts/install-windows-service.ps1` and local Windows Defender Firewall.
2. **Add `[LibraryImport("kfr_core")]` for `kfr_media_*` in `apps/windows/Bridge/KfrCoreBridge.cs`** (exact signatures in `crates/kfr-core/native/include/kfr_stream.h`):
   - `kfr_media_host_start` / `kfr_media_host_authorize_session` / `kfr_media_host_send_frame` / `kfr_media_host_stop`
   - `kfr_media_client_connect` / `kfr_media_client_send_input` / `kfr_media_client_disconnect`
3. **Wire Host & Client in `MainWindow.xaml.cs` + `StreamSessionWindow.xaml.cs`**:
   - **Host mode** (when `允许协助` is toggled ON):
     - Read `cert_path` and `key_path` from `DaemonIpcClient.GetStatusAsync()`, call `kfr_media_host_start("0.0.0.0:52889", certPath, keyPath, ...)`.
     - Poll `{"op": "poll_authorized_sessions"}` every 250ms and forward each returned `session_id` to `kfr_media_host_authorize_session`.
     - On `on_session(state=1)`: feed `D3D11ZeroCopyLoopback` GPU frames → `WmfHardwareCodec` HEVC/H.264 Annex-B encoder → `kfr_media_host_send_frame` (`codec=2` for HEVC, `1` for H.264, `flags=0x01` on IDR); forward `on_input` directly to `WindowsInputInjector`.
   - **Client mode** (when `StreamSessionWindow` opens for a non-local device such as Mac `192.168.5.9`):
     - Call `kfr_media_client_connect("192.168.5.9:52889", spkiPin, sessionId, ...)` → decode received Annex-B payload via `WmfHardwareCodec` / D3D11VA straight into `FLIP_DISCARD` swapchain, and forward mouse/key events via `kfr_media_client_send_input`.
