#include <string.h>
#include "Limelight.h"

typedef int (*KfrFrame)(void *, const LENTRY *, int, int, int, int, bool, uint64_t);
typedef void (*KfrRumble)(void *, uint16_t, uint16_t, uint16_t);
typedef void (*KfrAudioInit)(void *, int, int, int);
typedef void (*KfrAudioSample)(void *, const uint8_t *, int);
typedef void (*KfrAudioCleanup)(void *);
typedef bool (*KfrInterrupted)(const void *);

static KfrFrame frame_callback;
static KfrRumble rumble_callback;
static KfrAudioInit audio_init_callback;
static KfrAudioSample audio_sample_callback;
static KfrAudioCleanup audio_cleanup_callback;
static void *callback_context;
static KfrInterrupted interrupted_callback;
static const void *interruption_context;
static int codec, frame_width, frame_height;
extern uint16_t KfrGameStreamPortOffset;

static int audio_init(int audio_config, const POPUS_MULTISTREAM_CONFIGURATION opus_config,
                      void *context, int flags) {
    (void)audio_config;
    (void)context;
    (void)flags;
    if (audio_init_callback != NULL && opus_config != NULL) {
        audio_init_callback(callback_context, opus_config->sampleRate,
                            opus_config->channelCount, opus_config->samplesPerFrame);
    }
    return 0;
}

static void audio_decode(char *sample_data, int sample_length) {
    if (audio_sample_callback != NULL && sample_data != NULL && sample_length > 0) {
        audio_sample_callback(callback_context, (const uint8_t *)sample_data, sample_length);
    }
}

static void audio_cleanup(void) {
    if (audio_cleanup_callback != NULL) {
        audio_cleanup_callback(callback_context);
    }
}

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
                 KfrAudioInit on_audio_init, KfrAudioSample on_audio_sample,
                 KfrAudioCleanup on_audio_cleanup,
                 const void *interrupt_context, KfrInterrupted interrupted) {
    SERVER_INFORMATION server = {0};
    STREAM_CONFIGURATION config = {0};
    DECODER_RENDERER_CALLBACKS video = {0};
    AUDIO_RENDERER_CALLBACKS audio = {0};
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
    audio_init_callback = on_audio_init;
    audio_sample_callback = on_audio_sample;
    audio_cleanup_callback = on_audio_cleanup;
    callback_context = context;
    interruption_context = interrupt_context;
    interrupted_callback = interrupted;
    KfrGameStreamPortOffset = port_offset;
    video.setup = setup;
    video.submitDecodeUnit = submit;
    listener.rumble = rumble;
    listener.stageStarting = stage_starting;
    PAUDIO_RENDERER_CALLBACKS audio_ptr = NULL;
    if (on_audio_init != NULL || on_audio_sample != NULL || on_audio_cleanup != NULL) {
        audio.init = audio_init;
        audio.decodeAndPlaySample = audio_decode;
        audio.cleanup = audio_cleanup;
        audio.capabilities = CAPABILITY_DIRECT_SUBMIT | CAPABILITY_SUPPORTS_ARBITRARY_AUDIO_DURATION;
        audio_ptr = &audio;
    }
    return LiStartConnection(&server, &config, &listener, &video, audio_ptr, NULL, 0, NULL, 0);
}
