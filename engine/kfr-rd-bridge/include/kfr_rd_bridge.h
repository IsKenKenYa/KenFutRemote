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

/* 回调在后台线程执行，数据只在回调期间有效。D3D11 data 为借用的共享句柄。
 * 清除回调会等待正在执行的回调结束。回调应安排异步工作，避免在回调内调用本接口。 */
uint32_t kfr_rd_abi_version(void);
/* config_dir 为绝对路径。进程内重新初始化时使用同一目录。 */
int32_t kfr_rd_init(const char *config_dir);
void kfr_rd_shutdown(void);
/* rpc_call 与 stats_json 返回的字符串由调用方交给 free_string 释放。 */
void kfr_rd_free_string(char *ptr);
char *kfr_rd_rpc_call(const char *method, const char *params_json);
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
int32_t kfr_rd_session_send_files_json(uint64_t handle, const char *paths_json);

#ifdef __cplusplus
}
#endif
#endif
