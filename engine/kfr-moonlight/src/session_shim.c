#include <string.h>
#include "Limelight.h"

typedef int (*KfrFrame)(void *, const LENTRY *, int, int, int, int, bool, uint64_t);
typedef void (*KfrRumble)(void *, uint16_t, uint16_t, uint16_t);
typedef bool (*KfrInterrupted)(const void *);

static KfrFrame frame_callback;
static KfrRumble rumble_callback;
static void *callback_context;
static KfrInterrupted interrupted_callback;
static const void *interruption_context;
static int codec, frame_width, frame_height;
extern uint16_t KfrGameStreamPortOffset;

static int setup(int format, int width, int height, int fps, void *context, int flags) {
    (void)fps;
    (void)context;
    (void)flags;
    codec = format;
    frame_width = width;
    frame_height = height;
    return 0;
}

static int submit(PDECODE_UNIT unit) {
    return frame_callback(callback_context, unit->bufferList, unit->fullLength,
                          codec, frame_width, frame_height,
                          unit->frameType == FRAME_TYPE_IDR, unit->presentationTimeUs);
}

static void rumble(uint16_t controller, uint16_t low, uint16_t high) {
    rumble_callback(callback_context, controller, low, high);
}

static void stage_starting(int stage) {
    (void)stage;
    if (interrupted_callback(interruption_context)) {
        LiInterruptConnection();
    }
}

int kfr_ml_start(const char *host, const char *app_version, const char *gfe_version,
                 const char *url, int server_codecs, uint16_t port_offset, int width, int height, int fps,
                 int bitrate, int formats, const uint8_t *key, const uint8_t *iv,
                 void *context, KfrFrame frame, KfrRumble vibration,
                 const void *interrupt_context, KfrInterrupted interrupted) {
    SERVER_INFORMATION server = {0};
    STREAM_CONFIGURATION config = {0};
    DECODER_RENDERER_CALLBACKS video = {0};
    CONNECTION_LISTENER_CALLBACKS listener = {0};
    server.address = host;
    server.serverInfoAppVersion = app_version;
    server.serverInfoGfeVersion = gfe_version;
    server.rtspSessionUrl = url;
    server.serverCodecModeSupport = server_codecs;
    config.width = width;
    config.height = height;
    config.fps = fps;
    config.bitrate = bitrate;
    config.packetSize = 1024;
    config.streamingRemotely = STREAM_CFG_AUTO;
    config.audioConfiguration = AUDIO_CONFIGURATION_STEREO;
    config.supportedVideoFormats = formats;
    config.encryptionFlags = ENCFLG_ALL;
    memcpy(config.remoteInputAesKey, key, sizeof(config.remoteInputAesKey));
    memcpy(config.remoteInputAesIv, iv, sizeof(config.remoteInputAesIv));
    frame_callback = frame;
    rumble_callback = vibration;
    callback_context = context;
    interruption_context = interrupt_context;
    interrupted_callback = interrupted;
    KfrGameStreamPortOffset = port_offset;
    video.setup = setup;
    video.submitDecodeUnit = submit;
    listener.rumble = rumble;
    listener.stageStarting = stage_starting;
    return LiStartConnection(&server, &config, &listener, &video, NULL, NULL, 0, NULL, 0);
}
