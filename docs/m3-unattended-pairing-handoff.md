# M3 Unified Single-Port (`:52888`) Core State & Zero-Code Unattended Pairing Handoff (macOS + Windows)

> Strictly aligned with `AGENTS.md` / `CLAUDE.md` Iron Rules 1–7. Both Windows (`apps/windows`) and macOS (`apps/macos`) share ONE Rust implementation in `crates/kfr-core` (`libkfr_core.dylib` / `kfr_core.dll`) for state persistence, TLS/Ed25519 identity, permanent unattended pairing, and **single-port (`:52888`)** ALPN-multiplexed QUIC hosting (**`:52889` is completely retired**).

## What Changed in Shared Rust (`crates/kfr-protocol` & `crates/kfr-core`)

1. **Single Data Root (`crates/kfr-core/src/store/`)**:
   - Windows: `%LOCALAPPDATA%\KenFutRemote\`
   - macOS: `~/Library/Application Support/KenFutRemote/`
   - Contains **ONE** state file (`kfr-state.json`) and **ONE** identity directory (`identity/lan-direct-{cert,key}.pem`). Zero cross-directory fallbacks, fail-closed on malformed pins or partial identity.
   - Single Ed25519 PKCS#8 keypair powers BOTH TLS 1.3 (`:52888`) AND client-side unattended `PublicKeyAuth` signatures.

2. **Single-Port (`:52888`), Single-Cert Unified Host (`crates/kfr-core/src/unified/host.rs`)**:
   - ONE `quinn::Endpoint` bound to `0.0.0.0:52888` with ONE `rustls::ServerConfig` multiplexing BOTH:
     - `ALPN "kfr-lan-direct-v1"`: `PublicKeyAuth` (Ed25519 zero-code unattended) & `PasscodeAuth` (6-digit Argon2id pairing / assist), returning `gamestream_port = 52888`.
     - `ALPN "kfr-media-v1"`: E2EE video uni-streams + RFC 9221 `QUIC DATAGRAM` mouse/keyboard/audio on the **EXACT SAME `:52888` port and certificate**.
   - **Zero `:52889` port, zero `kfrd` child process in user mode, impossible to hit `error 49` cert mismatch.**

3. **Permanent One-Time Ed25519 Pairing (`PublicKeyAuth`) vs Temporary Assist (`PasscodeAuth`)**:
   - **Direct / Owned Devices (`pair_permanently = true`)**: pair once with 6-digit code → host stores client Ed25519 pubkey in `paired_clients` (`trusted_controllers`). Future connects sign `kfr-unattended-v1\n<host_spki>\n<client_id>\n<ts>\n<nonce>` with Ed25519 private key → **zero-code, zero-popup instant connect** even when temporary Remote Assist is OFF.
   - **Remote Assist (`pair_permanently = false`)**: ephemeral one-time session; retains TOFU SPKI pin in `tofu_pins` without granting unattended access.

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

// Unified Single-Port (:52888), Single-Cert Host (auth/pairing + E2EE media)
KfrCoreHostHandle  *kfr_core_host_start(
    KfrCoreStoreHandle *store, const char *bind_addr,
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

// Direct Client Auth (pass NULL passcode for zero-code PublicKeyAuth; 6-digit code for PasscodeAuth)
char               *kfr_core_direct_connect_json(
    KfrCoreStoreHandle *store, const char *endpoint_addr, const char *passcode_or_null,
    uint8_t pair_permanently, const char *client_display_name, uint8_t client_platform_code,
    uint32_t timeout_ms);
```

## macOS Wire-Up Checklist (4 Steps, Zero `:52889`)

1. Pull latest branch and rebuild `libkfr_core.dylib`: `cargo build --release -p kfr-core --lib`.
2. Open `kfr_core_store_open(NULL)` in `AppStore` and replace `AppPreferencesStore` / `kfrd` spawning with `kfr_core_store_get_state_json` + `kfr_core_host_start(store, "0.0.0.0:52888", ...)`.
3. Forward ScreenCaptureKit VideoToolbox Annex-B frames into `kfr_core_host_send_frame` (and delete `:52889` references).
4. When clicking Connect on a saved paired device, call `kfr_core_direct_connect_json(store, endpoint, NULL, 0, hostName, 1, 4500)` → dial `media_endpoint` (`:52888`) with `kfr_core_media_client_connect` immediately (0 popups!). For relay fallback, call `kfr_core_host_attach_relay` / `kfr_core_media_client_connect_relay` concurrently. Only prompt for 6-digit code if `paired == false` or `needs_passcode == true`.

