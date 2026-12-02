# M3 Unified Core State, Single-Cert Host & Zero-Code Unattended Pairing Handoff (macOS + Windows)

> Both Windows (`apps/windows`) and macOS (`apps/macos`) now share a single Rust implementation in `crates/kfr-core` (`libkfr_core.dylib` / `kfr_core.dll`) for state persistence, TLS/Ed25519 identity, permanent unattended pairing, and single-process `:52888` + `:52889` hosting.

## What Changed in Shared Rust (`crates/kfr-protocol` & `crates/kfr-core`)

1. **Single Data Root (`crates/kfr-core/src/store.rs`)**:
   - Windows: `%LOCALAPPDATA%\KenFutRemote\`
   - macOS: `~/Library/Application Support/KenFutRemote/`
   - Contains **ONE** state file (`kfr-state.json`) and **ONE** identity directory (`identity/lan-direct-{cert,key}.pem`). No cross-directory fallbacks, no scattered preference/pin JSON files.
   - The single Ed25519 PKCS#8 keypair powers BOTH TLS 1.3 (`:52888` & `:52889`, guaranteeing identical SPKI fingerprints) AND client-side unattended authentication signatures.

2. **Permanent One-Time Ed25519 Pairing + Zero-Code Reconnect (`crates/kfr-protocol/src/extensions/lan_direct.rs` & `crates/kfr-core/src/host_service.rs`)**:
   - Backward-compatible optional fields on `LanBootstrapRequest` / `LanBootstrapResponse` (`#[serde(default)]`).
   - **Direct / Owned Devices (`pair_permanently = true`)**:
     1. First connection sends 6-digit verification code + client's 32-byte Ed25519 public key (`client_ed25519_pub_hex`).
     2. Host verifies 6-digit code (Argon2id + 5/30s rate-limit) and persists the client's Ed25519 public key in `kfr-state.json` → `paired_clients`.
     3. All subsequent connections send an empty passcode plus a fresh Ed25519 signature over:
        `kfr-unattended-v1\n<host_spki_hex>\n<client_device_id>\n<timestamp_unix>\n<16byte_nonce_hex>`
        (validated inside pinned TLS 1.3 with ±120s clock window + 300s anti-replay nonce cache).
     4. Host authorizes `:52889` immediately in-memory — **zero 6-digit prompt**, even when temporary Remote Assist is toggled OFF.
     5. Revoking a client via `kfr_core_store_revoke_paired_client` blocks unattended reconnect immediately (`unpaired_client`).
   - **Remote Assist (`pair_permanently = false`)**:
     - Ephemeral one-time 6-digit code session only; never persists to `paired_clients`.

3. **Single-Process, Single-Cert Unified Host (`kfr_core_host_*`)**:
   - Replaces spawning a separate `kfrd` child process + IPC session polling in desktop user mode.
   - `kfr_core_host_start` binds `:52888` (`kfr-lan-direct-v1`) and `:52889` (`kfr-media-v1`) in the SAME process using the SAME in-memory TLS cert & authorized-session map.

## C ABI Summary (`crates/kfr-core/native/include/kfr_stream.h`)

All returned `char*` JSON strings must be freed with `kfr_core_string_free`.

```c
// Unified State Store
KfrCoreStoreHandle *kfr_core_store_open(const char *data_dir_or_null);
void                kfr_core_store_close(KfrCoreStoreHandle *handle);
char               *kfr_core_store_info_json(KfrCoreStoreHandle *handle);
char               *kfr_core_store_get_state_json(KfrCoreStoreHandle *handle);
int32_t             kfr_core_store_update_preferences_json(KfrCoreStoreHandle *handle, const char *prefs_json);
int32_t             kfr_core_store_upsert_host_json(KfrCoreStoreHandle *handle, const char *host_json);
int32_t             kfr_core_store_remove_host(KfrCoreStoreHandle *handle, const char *endpoint_or_id);
int32_t             kfr_core_store_revoke_paired_client(KfrCoreStoreHandle *handle, const char *ed25519_pub_hex);

// Unified Single-Cert Host (:52888 auth/pairing + :52889 media)
KfrCoreHostHandle  *kfr_core_host_start(
    KfrCoreStoreHandle *store, const char *auth_bind_addr, const char *media_bind_addr,
    const char *display_name, uint8_t platform_code, const char *temp_passcode,
    uint32_t native_w, uint32_t native_h, uint16_t max_fps, uint8_t codecs_mask,
    KfrMediaInputCb on_input, KfrMediaHostSessionCb on_session, void *user_ctx,
    char **err_out);
int32_t             kfr_core_host_set_assist_config(
    KfrCoreHostHandle *host, uint8_t allow_remote_assist, uint8_t allow_unattended_paired,
    uint8_t policy_code, const char *temp_passcode, const char *custom_passcode);
int32_t             kfr_core_host_send_frame(
    KfrCoreHostHandle *host, uint64_t frame_id, uint64_t pts_us, uint8_t codec, uint8_t flags,
    uint16_t width, uint16_t height, const uint8_t *payload_ptr, uint32_t payload_len);
char               *kfr_core_host_status_json(KfrCoreHostHandle *host);
void                kfr_core_host_stop(KfrCoreHostHandle *host);

// Direct Client Auth (pass NULL passcode for zero-code unattended Ed25519; 6-digit code to pair/assist)
char               *kfr_core_direct_connect_json(
    KfrCoreStoreHandle *store, const char *endpoint_addr, const char *passcode_or_null,
    uint8_t pair_permanently, const char *client_display_name, uint8_t client_platform_code,
    uint32_t timeout_ms);
```

## macOS Wire-Up Checklist (~4 steps)

1. Rebuild `libkfr_core.dylib`: `cargo build --release -p kfr-core --lib`.
2. Open `kfr_core_store_open(NULL)` at app startup and read `saved_hosts`, `paired_clients`, and `preferences` from `kfr_core_store_get_state_json`.
3. Replace spawning user-mode `kfrd` + `kfr_media_host_start` with a single `kfr_core_host_start(store, "0.0.0.0:52888", "0.0.0.0:52889", ...)` call, forwarding ScreenCaptureKit VideoToolbox Annex-B frames into `kfr_core_host_send_frame`.
4. When connecting to a saved Direct Device, call `kfr_core_direct_connect_json(store, endpoint, NULL, 0, hostName, 1, 4500)` first; if `accepted == true`, dial `:52889` immediately with zero prompt. Only if `needs_passcode == true`, prompt once for the 6-digit code and call `kfr_core_direct_connect_json(store, endpoint, code, 1, hostName, 1, 4500)`.
