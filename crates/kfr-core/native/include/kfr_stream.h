/* SPDX-License-Identifier: AGPL-3.0-only */
#ifndef KFR_STREAM_H
#define KFR_STREAM_H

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

#ifdef __cplusplus
}
#endif

#endif
