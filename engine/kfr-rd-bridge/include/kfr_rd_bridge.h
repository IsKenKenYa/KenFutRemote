#ifndef KFR_RD_BRIDGE_H
#define KFR_RD_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef void (*KfrRdEventCallback)(const char *event_json, void *user_data);
typedef void (*KfrRdVideoCallback)(uint64_t handle, int32_t frame_kind,
                                   const uint8_t *data, size_t length,
                                   uint32_t width, uint32_t height,
                                   uint64_t pts_us, uint64_t extra_luid,
                                   void *user_data);

enum KfrRdSessionMode {
    KFR_RD_CONTROL = 0,
    KFR_RD_VIEW_ONLY = 1,
    KFR_RD_FILE_TRANSFER = 2,
    KFR_RD_TERMINAL = 3,
    KFR_RD_PORT_FORWARD = 4
};

enum KfrRdVideoFrameKind {
    KFR_RD_H264 = 0,
    KFR_RD_H265 = 1,
    KFR_RD_PIXEL_BUFFER = 2,
    KFR_RD_D3D11_SHARED_HANDLE = 3
};

enum KfrRdInputEventKind {
    KFR_RD_INPUT_MOUSE_MOVE_ABS = 0,
    KFR_RD_INPUT_MOUSE_MOVE_REL = 1,
    KFR_RD_INPUT_MOUSE_BUTTON   = 2,
    KFR_RD_INPUT_MOUSE_WHEEL    = 3,
    KFR_RD_INPUT_KEY            = 4,
    KFR_RD_INPUT_RELEASE_ALL    = 5
};

typedef struct KfrRdInputEvent {
    uint32_t kind;   /* KfrRdInputEventKind */
    uint32_t code;   /* 鼠标按键 0..4 或 PC/AT Set 1 scancode。 */
    uint32_t flags;  /* 第 0 位表示按下，第 8..11 位依次为 Shift、Ctrl、Alt、Meta。 */
    uint32_t reserved;
    double a;        /* x 或 dx */
    double b;        /* y 或 dy */
} KfrRdInputEvent;   /* 32 字节，按 8 字节对齐。 */

/* 回调在后台线程执行，数据只在回调期间有效。D3D11 data 为借用的共享句柄。
 * 清除回调会等待正在执行的回调结束。回调应安排异步工作，避免在回调内调用本接口。 */
uint32_t kfr_rd_abi_version(void);
/* config_dir 为绝对路径。进程内重新初始化时使用同一目录。 */
int32_t kfr_rd_init(const char *config_dir);
void kfr_rd_shutdown(void);
/* rpc_call 与 stats_json 返回的字符串由调用方交给 free_string 释放。 */
void kfr_rd_free_string(char *ptr);
char *kfr_rd_rpc_call(const char *method, const char *params_json);
/* displays 列出各显示器的 refresh_rate_hz（0 表示未知）、refresh_hz 和 is_virtual。
 * cursor_shape 包含 session_handle、cursor_id、hotx、hoty、width、height 和
 * colors_base64（逐行排列的 RGBA 像素）。cursor_position 包含 session_handle、x 和 y。
 * cursor 事件继续通过 shape 字符串选择已收到的形状。 */
void kfr_rd_set_event_callback(KfrRdEventCallback cb, void *user_data);

uint64_t kfr_rd_session_connect(const char *peer_id, const char *password, int32_t mode);
void kfr_rd_session_disconnect(uint64_t handle);
char *kfr_rd_session_stats_json(uint64_t handle);
void kfr_rd_session_set_video_callback(uint64_t handle, KfrRdVideoCallback cb, void *user_data);
int32_t kfr_rd_session_set_fps(uint64_t handle, uint32_t fps);
int32_t kfr_rd_session_switch_display(uint64_t handle, uint32_t display);
int32_t kfr_rd_session_set_privacy_mode(uint64_t handle, int32_t enabled);
int32_t kfr_rd_session_set_audio_mute(uint64_t handle, int32_t muted);
int32_t kfr_rd_session_send_sas(uint64_t handle);
int32_t kfr_rd_session_send_input_json(uint64_t handle, const char *input_json);
/* 返回 0 表示已接收整批输入，负数表示错误。count 为 0 时 events 可以为 NULL。 */
int32_t kfr_rd_session_send_input_events(uint64_t handle,
                                         const KfrRdInputEvent *events,
                                         size_t count);
int32_t kfr_rd_session_send_files_json(uint64_t handle, const char *paths_json);

/* accept/reject 用于等待确认的请求。disconnect 用于已连接的会话。 */
int32_t kfr_rd_incoming_accept(uint32_t conn_id);
int32_t kfr_rd_incoming_reject(uint32_t conn_id);
int32_t kfr_rd_incoming_disconnect(uint32_t conn_id);
int32_t kfr_rd_session_submit_2fa(uint64_t handle, const char *code_utf8, int32_t trust_device);

/* 返回 JSON，调用方使用 kfr_rd_free_string 释放。成功排队后通过回调发送结果。
 * read_dir: path, is_remote=true, include_hidden=false
 * upload/download: path（来源）, to（目标）, include_hidden=false
 * create_dir: path, is_remote=true
 * remove: path, is_remote=true, is_dir=false（目录删除只移除空目录）
 * cancel: job_id
 * confirm_override: job_id, file_num, need_override, is_upload, remember=false */
char *kfr_rd_session_fs_call(uint64_t handle, const char *op_utf8, const char *params_json_utf8);

/* open/resize: terminal_id, rows, cols
 * input: terminal_id, data（UTF-8 文本）
 * close: terminal_id */
int32_t kfr_rd_session_terminal_call(uint64_t handle, const char *op_utf8, const char *params_json_utf8);

#ifdef __cplusplus
}
#endif
#endif
