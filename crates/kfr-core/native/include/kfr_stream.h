/* SPDX-License-Identifier: AGPL-3.0-only */
#ifndef KFR_STREAM_H
#define KFR_STREAM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KFR_STREAM_ABI_VERSION 1u
#define KFR_STREAM_STATE_STARTED 1u
#define KFR_STREAM_STATE_STOPPED 2u
#define KFR_STREAM_CODEC_H264 1u
#define KFR_STREAM_CODEC_HEVC 2u
#define KFR_STREAM_CODEC_AV1 3u
#define KFR_STREAM_CHROMA_YUV420 1u
#define KFR_STREAM_CHROMA_YUV444 2u

/* Capability bitmap granted to a remote session. The host is the only authority: it clamps
 * whatever the controlling device asks for and re-checks every inbound packet. */
#define KFR_PERM_VIEW 0x0001u
#define KFR_PERM_INPUT 0x0002u
#define KFR_PERM_AUDIO 0x0004u
#define KFR_PERM_CLIPBOARD 0x0008u
#define KFR_PERM_FILE_TRANSFER 0x0010u
#define KFR_PERM_PORT_FORWARD 0x0020u
#define KFR_PERM_PRIVACY_MODE 0x0040u
#define KFR_PERM_ALL 0x007Fu

/* codecs_mask bits shared by host/client start-up and kfr-policy overrides. */
#define KFR_CODEC_MASK_H264 0x01u
#define KFR_CODEC_MASK_HEVC 0x02u
#define KFR_CODEC_MASK_AV1 0x04u
/* Set only when the hardware encoder was proven able to emit 4:4:4 / 10-bit HDR10.
 * Leaving these clear negotiates 4:2:0 SDR instead of guessing. */
#define KFR_CODEC_MASK_ALLOW_CHROMA_444 0x08u
#define KFR_CODEC_MASK_ALLOW_HDR10 0x10u

/* Errors returned by the media entry points. */
#define KFR_MEDIA_ERR_AUDIO_PERMISSION_DENIED (-9)
#define KFR_MEDIA_ERR_NO_CONNECTION (-4)
#define KFR_MEDIA_ERR_NOT_READY (-5)
#define KFR_MEDIA_ERR_INVALID_ARGUMENT (-6)
#define KFR_MEDIA_ERR_SEND_FAILED (-8)
#define KFR_MEDIA_ERR_RELAY_TIMEOUT (-10)
#define KFR_MEDIA_ERR_CLIPBOARD_PERMISSION_DENIED (-11) /* permission_denied_clipboard */

/* Audio is Opus 48 kHz stereo, 10 ms frames, one packet per QUIC DATAGRAM. */
#define KFR_AUDIO_SAMPLE_RATE 48000u
#define KFR_AUDIO_CHANNELS 2u
#define KFR_AUDIO_FRAME_MS 10u

typedef struct KfrStreamSession KfrStreamSession;

typedef struct KfrStreamConfig {
    const char *server_address;
    /* Borrowed HWND or CAMetalLayer*. NULL requests headless operation. */
    void *native_window_handle;
    uint32_t width;
    uint32_t height;
    uint32_t bitrate_kbps;
    uint16_t fps;
    uint16_t video_packet_size;
    uint8_t codec;
    uint8_t chroma;
    uint8_t hdr10;
} KfrStreamConfig;

/* Monotonic microseconds in each endpoint's clock domain; zero means unavailable.
 * Host and client timestamps must not be subtracted without clock alignment. */
typedef struct KfrFrameTimingStats {
    uint64_t capture_start_us;
    uint64_t capture_done_us;
    uint64_t encode_start_us;
    uint64_t encode_done_us;
    uint64_t packetize_done_us;
    uint64_t pacer_exit_us;
    uint64_t recv_first_pkt_us;
    uint64_t assembly_done_us;
    uint64_t decode_start_us;
    uint64_t decode_done_us;
    uint64_t present_done_us;
} KfrFrameTimingStats;

/* Callbacks are optional. They may run on native threads during start/stop or
 * streaming. Do not reenter the session API from a callback. Telemetry is
 * borrowed only for the callback, and frame events do not transfer ownership. */
typedef struct KfrClientCallbacks {
    void (*on_state_changed)(void *context, uint32_t state);
    void (*on_decoded_frame)(void *context, uint64_t frame_id);
    void (*on_present_frame)(void *context, uint64_t frame_id);
    void (*on_input_ack)(void *context, uint64_t input_id);
    void (*on_frame_telemetry)(void *context, uint64_t frame_id, const KfrFrameTimingStats *stats);
} KfrClientCallbacks;

/* Serialize session calls. The native backend may reject a second active stream. */
typedef struct KfrStreamApi {
    /* Copies config, its address string, and the callback table if needed.
     * Window and context remain caller-owned and valid until destroy returns.
     * No callbacks during create; NULL indicates failure. */
    KfrStreamSession *(*create)(const KfrStreamConfig *config,
                                const KfrClientCallbacks *callbacks,
                                void *context);
    /* Zero on success. A failed start leaves no callbacks in flight. */
    int32_t (*start)(KfrStreamSession *session);
    /* Idempotent; waits for in-flight callbacks and prevents new ones until start. */
    void (*stop)(KfrStreamSession *session);
    /* Must be called after stop, and never invokes callbacks. */
    void (*destroy)(KfrStreamSession *session);
} KfrStreamApi;

/* Returns an immutable, process-lifetime table, or NULL for unsupported versions. */
const KfrStreamApi *kfr_exchange_client_interface(uint32_t abi_version);

typedef struct KfrCoreControllerHandle KfrCoreControllerHandle;

/* Controller extensions exported by kfr_core. Session IDs are borrowed
 * NUL-terminated UTF-8 strings. Commands return zero on success, -4 for an
 * inactive or mismatched session, -5 for invalid enum codes and -6 for
 * out-of-range capture settings. */
int32_t kfr_core_controller_update_capture_for_session(
    KfrCoreControllerHandle *handle, const char *session_id, uint8_t codec,
    uint32_t width, uint32_t height, uint16_t fps, uint32_t bitrate_kbps,
    uint8_t chroma, uint8_t hdr10);
int32_t kfr_core_controller_disconnect_for_session(
    KfrCoreControllerHandle *handle, const char *session_id);

/* Returns the clamped unsigned 16-bit size as a nonnegative value, or a
 * negative error code for an invalid tier. */
int32_t kfr_core_clamp_video_packet_size_checked(uint8_t tier, uint16_t requested_size);

/* Returns redacted text or JSON in the same input format. String inputs are
 * borrowed NUL-terminated UTF-8. A NULL result indicates invalid input or failure.
 * Free non-NULL results from either function with kfr_core_string_free. */
char *kfr_core_diagnostics_redact_json(const char *input_utf8);
/* Sorts an array of {"address":"IP:port","kind":"host"} objects. IPv6 addresses
 * use square brackets. Kinds are host, mesh, server_reflexive, domestic_relay,
 * and tls443_fallback. Equal priorities retain input order. */
char *kfr_core_rank_candidates_json(const char *candidates_json);
void kfr_core_string_free(char *ptr);

/* All timings are microseconds. Returns 0 capture, 1 encode, 2 transport,
 * 3 decode, 4 render, or 5 frame loss. */
uint8_t kfr_core_telemetry_classify_jank(uint64_t capture_us, uint64_t encode_us,
    uint64_t network_us, uint64_t jitter_us, uint64_t decode_us, uint64_t render_us,
    uint32_t dropped_before);

/* Returns zero for a valid port, -1 for port zero, or -2 for Apollo admin HTTPS. */
int32_t kfr_core_port_forward_validate(uint16_t remote_port);

/* Live single-QUIC cross-machine media C ABI (`ALPN "kfr-media-v1"` on the unified UDP :52888). */
typedef struct KfrMediaHostHandle KfrMediaHostHandle;
typedef struct KfrMediaClientHandle KfrMediaClientHandle;

typedef void (*KfrMediaInputCb)(void *ctx, uint8_t packet_type, int32_t a, int32_t b, int32_t c, int32_t d);
typedef void (*KfrMediaHostSessionCb)(void *ctx, uint8_t state, uint8_t codec, uint32_t width, uint32_t height, uint16_t fps, uint32_t bitrate_kbps);
typedef void (*KfrMediaFrameCb)(void *ctx, uint64_t frame_id, uint64_t pts_us, uint8_t codec, uint8_t flags, uint16_t width, uint16_t height, const uint8_t *payload, uint32_t payload_len);
/* detail_utf8 为稳定的状态码，由应用映射为界面文案。 */
typedef void (*KfrMediaClientStateCb)(void *ctx, uint8_t state, const char *detail_utf8);
typedef void (*KfrMediaControlCb)(void *ctx, const char *json_utf8);
typedef void (*KfrMediaAudioCb)(void *ctx, uint32_t seq, uint64_t timestamp_us, const int16_t *pcm16, uint32_t sample_count);

KfrMediaHostHandle *kfr_core_media_host_start(
    const char *bind_addr, const char *cert_pem_path, const char *key_pem_path,
    uint32_t native_w, uint32_t native_h, uint16_t max_fps, uint8_t codecs_mask,
    KfrMediaInputCb on_input, KfrMediaHostSessionCb on_session, void *user_ctx);
int32_t kfr_core_media_host_authorize_session(KfrMediaHostHandle *handle, const char *session_id);
int32_t kfr_core_media_host_send_frame(
    KfrMediaHostHandle *handle, uint64_t frame_id, uint64_t pts_us, uint8_t codec, uint8_t flags,
    uint16_t width, uint16_t height, const uint8_t *payload_ptr, uint32_t payload_len);
/* Process-local monotonic microseconds. Returns 0 on failure. Use this clock for
 * all timed send and present timestamps; endpoint clocks are not synchronized. */
uint64_t kfr_core_media_timing_now_us(void);
/* Zero timestamps indicate unavailable stages; nonzero timestamps must be ordered. */
int32_t kfr_core_media_host_send_frame_timed(
    KfrMediaHostHandle *handle, uint64_t frame_id, uint64_t pts_us, uint8_t codec, uint8_t flags,
    uint16_t width, uint16_t height, const uint8_t *payload_ptr, uint32_t payload_len,
    uint64_t capture_start_us, uint64_t capture_done_us,
    uint64_t encode_start_us, uint64_t encode_done_us);
/* Local latency percentiles in microseconds; free with kfr_core_string_free.
 * Returns NULL on failure; network and E2E latency are unavailable (zero). */
char *kfr_core_media_host_timing_json(KfrMediaHostHandle *handle);
void kfr_core_media_host_stop(KfrMediaHostHandle *handle);

/* 直连默认传入 enable_e2ee=0；TLS 1.3 和 TOFU 指纹验证已提供加密保护，无需内层双重加密。
 * 显式传入非零值仍可启用内层 E2EE。 */
KfrMediaClientHandle *kfr_core_media_client_connect(
    const char *endpoint_addr, const char *spki_pin_hex, const char *session_id,
    uint32_t pref_w, uint32_t pref_h, uint16_t pref_fps, uint32_t bitrate_kbps,
    uint8_t codecs_mask, uint8_t allow_chroma_444, uint8_t allow_hdr10, uint16_t static_fps,
    uint8_t enable_e2ee,
    KfrMediaFrameCb on_frame, KfrMediaClientStateCb on_state, void *user_ctx);
/* Relay 始终启用内层 E2EE；忽略 enable_e2ee 的值，保留参数以兼容现有 ABI。
 * session_id 必须来自近期成功的直连认证；宿主身份未知时返回 relay_identity_untrusted 状态。 */
KfrMediaClientHandle *kfr_core_media_client_connect_relay(
    const char *relay_addr, const char *ticket_id_hex, const char *relay_spki_pin_hex,
    const char *session_id, uint32_t pref_w, uint32_t pref_h, uint16_t pref_fps,
    uint32_t bitrate_kbps, uint8_t codecs_mask, uint8_t enable_e2ee,
    KfrMediaFrameCb on_frame, KfrMediaClientStateCb on_state, void *user_ctx);
/* Bitmap the host granted to this session; 0 before the handshake completes. */
uint16_t kfr_core_media_client_granted_permissions(KfrMediaClientHandle *handle);
/* Current transport label, or NULL without an active session. Free with kfr_core_string_free. */
char *kfr_core_media_client_route_tag(KfrMediaClientHandle *handle);
/* Current route and WAN punch status. Free with kfr_core_string_free. */
char *kfr_core_media_client_punch_json(KfrMediaClientHandle *handle);
typedef struct KfrSignalSessionHandle KfrSignalSessionHandle;
/* Use a ws:// or wss:// origin. A NULL SPKI pin selects standard TLS trust. */
KfrSignalSessionHandle *kfr_core_signal_ws_start(const char *origin, const char *device_id,
    const char *token, const char *spki_pin_hex);
/* Queue an offer, answer or path message. Pending messages expire on disconnect. */
int32_t kfr_core_signal_ws_send(KfrSignalSessionHandle *handle, const char *json);
/* Returns 1 and an owned SignalEvent JSON string, 0 if empty, or a negative error. */
int32_t kfr_core_signal_ws_poll(KfrSignalSessionHandle *handle, char **event_json);
/* 0 invalid, 1 connecting, 2 connected, 3 reconnecting, 4 upgrade rejected. */
uint8_t kfr_core_signal_ws_state(KfrSignalSessionHandle *handle);
void kfr_core_signal_ws_stop(KfrSignalSessionHandle *handle);
int32_t kfr_core_media_client_send_input(
    KfrMediaClientHandle *handle, uint8_t packet_type, int32_t a, int32_t b, int32_t c, int32_t d);
int32_t kfr_core_media_client_set_control_callback(
    KfrMediaClientHandle *handle, KfrMediaControlCb on_control, void *user_ctx);
int32_t kfr_core_media_client_set_audio_callback(
    KfrMediaClientHandle *handle, KfrMediaAudioCb on_audio, void *user_ctx);
int32_t kfr_core_media_client_send_control_json(
    KfrMediaClientHandle *handle, const char *json_utf8);
/* Reports presentation once for a received frame. Returns -1 for an unknown,
 * already reported or evicted frame ID; -6 for invalid timestamps. */
int32_t kfr_core_media_client_report_present(KfrMediaClientHandle *handle,
    uint64_t frame_id, uint64_t decode_start_us, uint64_t decode_done_us, uint64_t present_done_us);
/* Local latency percentiles in microseconds; free with kfr_core_string_free. */
char *kfr_core_media_client_timing_json(KfrMediaClientHandle *handle);
void kfr_core_media_client_disconnect(KfrMediaClientHandle *handle);

/* Unified Single-Directory State Store + Single-Port (:52888) Single-Cert Host
 * + Zero-Code Ed25519 Unattended Pairing C ABI (shared by Windows & macOS). */
typedef struct KfrCoreStoreHandle KfrCoreStoreHandle;
typedef struct KfrCoreHostHandle KfrCoreHostHandle;

KfrCoreStoreHandle *kfr_core_store_open(const char *data_dir_or_null);
void kfr_core_store_close(KfrCoreStoreHandle *handle);
char *kfr_core_store_info_json(KfrCoreStoreHandle *handle);
char *kfr_core_store_get_state_json(KfrCoreStoreHandle *handle);
int32_t kfr_core_store_update_preferences_json(KfrCoreStoreHandle *handle, const char *prefs_json);
int32_t kfr_core_store_upsert_host_json(KfrCoreStoreHandle *handle, const char *host_json);
int32_t kfr_core_store_remove_host(KfrCoreStoreHandle *handle, const char *endpoint_or_id);
int32_t kfr_core_store_revoke_paired_client(KfrCoreStoreHandle *handle, const char *ed25519_pub_hex);
char *kfr_core_store_sign_signal_challenge_hex(
    KfrCoreStoreHandle *handle, const char *device_id, const char *nonce_hex,
    int64_t expires_at_unix, const char *candidates_json);
int32_t kfr_core_prepare_relay_identity(
    KfrCoreStoreHandle *store, const char *session_id, const char *host_ed25519_pub_hex);

KfrCoreHostHandle *kfr_core_host_start(
    KfrCoreStoreHandle *store, const char *bind_addr,
    const char *display_name, uint8_t platform_code, const char *temp_passcode,
    uint32_t native_w, uint32_t native_h, uint16_t max_fps, uint8_t codecs_mask,
    uint16_t permissions, uint16_t static_fps,
    KfrMediaInputCb on_input, KfrMediaHostSessionCb on_session, void *user_ctx,
    char **err_out);
int32_t kfr_core_host_authorize_relay_session(
    KfrCoreHostHandle *host, const char *session_id,
    const char *client_device_id, const char *client_ed25519_pub_hex);
int32_t kfr_core_host_authorize_relay_session_scoped(
    KfrCoreHostHandle *host, const char *session_id,
    const char *client_device_id, const char *client_ed25519_pub_hex,
    uint16_t max_permissions);
/* Call concurrently with client connect; relay pairing waits up to 10 seconds.
 * Returns 0 on success, -10 (relay_timeout) on timeout, -8 on attach failure. */
int32_t kfr_core_host_attach_relay(KfrCoreHostHandle *host, const char *relay_addr,
    const char *ticket_id_hex, const char *relay_spki_pin_hex);
int32_t kfr_core_host_set_assist_config(
    KfrCoreHostHandle *host, uint8_t allow_remote_assist, uint8_t allow_unattended_paired,
    uint8_t policy_code, const char *temp_passcode, const char *custom_passcode);
/* Replaces the granted bitmap; revoked capabilities stop working on the next packet and the
 * live controlling device receives a permission_revoked control message. Returns the newly
 * revoked bits so the UI can explain the change. */
uint16_t kfr_core_host_set_permissions(KfrCoreHostHandle *host, uint16_t permissions);
uint16_t kfr_core_host_granted_permissions(KfrCoreHostHandle *host);
/* JSON HostMediaCapabilities: negotiated codecs, 4:4:4/HDR support, max/static FPS, audio bitrate.
 * Free with kfr_core_string_free. */
char *kfr_core_host_capabilities_json(KfrCoreHostHandle *host);
int32_t kfr_core_host_send_frame(
    KfrCoreHostHandle *host, uint64_t frame_id, uint64_t pts_us, uint8_t codec, uint8_t flags,
    uint16_t width, uint16_t height, const uint8_t *payload_ptr, uint32_t payload_len);
/* Same as send_frame, but records capture/encode timestamps (microseconds in the
 * kfr_core_media_timing_now_us clock domain) for per-stage p50/p90/p99 telemetry. */
int32_t kfr_core_host_send_frame_timed(
    KfrCoreHostHandle *host, uint64_t frame_id, uint64_t pts_us, uint8_t codec, uint8_t flags,
    uint16_t width, uint16_t height, const uint8_t *payload_ptr, uint32_t payload_len,
    uint64_t capture_start_us, uint64_t capture_done_us,
    uint64_t encode_start_us, uint64_t encode_done_us);
/* Returns the host session timing aggregate as JSON; free with kfr_core_string_free. */
char *kfr_core_host_timing_json(KfrCoreHostHandle *host);
int32_t kfr_core_host_set_control_callback(
    KfrCoreHostHandle *host, KfrMediaControlCb on_control, void *user_ctx);
/* Returns KFR_MEDIA_ERR_CLIPBOARD_PERMISSION_DENIED when clipboard permission is revoked. */
int32_t kfr_core_host_send_control_json(
    KfrCoreHostHandle *host, const char *json_utf8);
/* Encodes interleaved 48 kHz stereo PCM16 into Opus 10 ms packets and sends them as QUIC
 * DATAGRAMs. Any chunk length is accepted; the host assigns packet sequence numbers itself.
 * Returns the number of packets queued, or KFR_MEDIA_ERR_AUDIO_PERMISSION_DENIED when the
 * session lacks KFR_PERM_AUDIO. */
int32_t kfr_core_host_send_audio_pcm16(
    KfrCoreHostHandle *host, uint64_t timestamp_us, const int16_t *pcm16_ptr, uint32_t sample_count);
/* Re-installs the Opus encoder at a new target bitrate (6000..510000 bps). Returns 0 on success. */
int32_t kfr_core_host_set_audio_bitrate(KfrCoreHostHandle *host, uint32_t bitrate_bps);
char *kfr_core_host_status_json(KfrCoreHostHandle *host);
void kfr_core_host_stop(KfrCoreHostHandle *host);

char *kfr_core_direct_connect_json(
    KfrCoreStoreHandle *store, const char *endpoint_addr, const char *passcode_or_null,
    uint8_t pair_permanently, const char *client_display_name, uint8_t client_platform_code,
    uint32_t timeout_ms);
char *kfr_core_direct_connect_with_candidates_json(
    KfrCoreStoreHandle *store, const char *endpoint_addr, const char *stun_candidates_json,
    const char *session_token_hex, const char *passcode_or_null, uint8_t pair_permanently,
    const char *client_display_name, uint8_t client_platform_code, uint32_t timeout_ms);
char *kfr_core_probe_host_json(
    KfrCoreStoreHandle *store, const char *endpoint_addr, uint32_t timeout_ms);

/* Unified `:52888` Sidecar (`kfr-sidecar-v2`) and Port Forward (`kfr-portfwd-v1`) C ABI */
typedef struct KfrCorePtyHandle KfrCorePtyHandle;
typedef struct KfrCorePortFwdHandle KfrCorePortFwdHandle;

char *kfr_core_sidecar_list_roots(
    const char *endpoint_utf8, const char *spki_hex_utf8, const char *session_id_utf8);
char *kfr_core_sidecar_list_dir(
    const char *endpoint_utf8, const char *spki_hex_utf8, const char *session_id_utf8,
    const char *path_utf8, uint8_t include_hidden);
char *kfr_core_sidecar_download_file(
    const char *endpoint_utf8, const char *spki_hex_utf8, const char *session_id_utf8,
    const char *remote_path_utf8, const char *local_path_utf8);
char *kfr_core_sidecar_upload_file(
    const char *endpoint_utf8, const char *spki_hex_utf8, const char *session_id_utf8,
    const char *local_path_utf8, const char *remote_path_utf8);
char *kfr_core_sidecar_clipboard_stage(
    const char *endpoint_utf8, const char *spki_hex_utf8, const char *session_id_utf8,
    const char *paths_json_utf8);
KfrCorePtyHandle *kfr_core_sidecar_pty_open(
    const char *endpoint_utf8, const char *spki_hex_utf8, const char *session_id_utf8,
    uint16_t cols, uint16_t rows);
int32_t kfr_core_sidecar_pty_write(
    KfrCorePtyHandle *handle, const uint8_t *data, size_t len);
int32_t kfr_core_sidecar_pty_resize(
    KfrCorePtyHandle *handle, uint16_t cols, uint16_t rows);
char *kfr_core_sidecar_pty_poll(KfrCorePtyHandle *handle, uint32_t timeout_ms);
void kfr_core_sidecar_pty_close(KfrCorePtyHandle *handle);
KfrCorePortFwdHandle *kfr_core_portfwd_start(
    const char *endpoint_utf8, const char *spki_hex_utf8, const char *session_id_utf8,
    const char *rule_id_utf8, const char *local_bind_utf8, const char *remote_host_utf8,
    uint16_t remote_port);
char *kfr_core_portfwd_status(KfrCorePortFwdHandle *handle);
void kfr_core_portfwd_stop(KfrCorePortFwdHandle *handle);
char *kfr_core_local_ipc_call(const char *endpoint_utf8, const char *request_json_utf8);
char *kfr_core_macos_virtual_display_toggle(
    uint8_t enabled, uint32_t width, uint32_t height, uint16_t refresh_hz);

#ifdef __cplusplus
}
#endif

#endif
