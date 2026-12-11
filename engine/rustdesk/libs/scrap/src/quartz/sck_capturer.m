#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#include <stdatomic.h>

enum { CaptureOK, CaptureUnavailable, CaptureFailed, CaptureIdle, CaptureInvalidInput, CaptureRebuild };
static const int64_t CaptureTimeout = 5 * NSEC_PER_SEC;
static atomic_uint DisplayGeneration;

static void display_changed(CGDirectDisplayID display, CGDisplayChangeSummaryFlags flags, void *context) {
    (void)display;
    (void)context;
    if (!(flags & kCGDisplayBeginConfigurationFlag)) {
        atomic_fetch_add_explicit(&DisplayGeneration, 1, memory_order_relaxed);
    }
}

API_AVAILABLE(macos(12.3))
@interface ScrapScreenCapture : NSObject <SCStreamOutput, SCStreamDelegate> {
@public
    SCStream *_stream;
    dispatch_queue_t _queue;
    CVPixelBufferRef _latest;
    BOOL _stopped;
    unsigned int _displayGeneration;
}
@end

@implementation ScrapScreenCapture
- (void)dealloc {
    if (_latest) CVPixelBufferRelease(_latest);
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    @synchronized (self) {
        _stopped = YES;
    }
    NSLog(@"ScreenCaptureKit stream stopped (%ld)", (long)error.code);
}

- (void)stream:(SCStream *)stream
    didOutputSampleBuffer:(CMSampleBufferRef)sample
                   ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeScreen || !CMSampleBufferIsValid(sample)) return;
    NSArray *attachments = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, false);
    NSNumber *status = attachments.firstObject[SCStreamFrameInfoStatus];
    if (!status || (status.integerValue != SCFrameStatusComplete &&
                    status.integerValue != SCFrameStatusStarted)) return;

    CVPixelBufferRef image = CMSampleBufferGetImageBuffer(sample);
    if (!image || CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_32BGRA) return;

    @synchronized (self) {
        if (_stopped) return;
        if (_latest) CVPixelBufferRelease(_latest);
        _latest = CVPixelBufferRetain(image);
    }
}
@end

API_AVAILABLE(macos(12.3))
static void stop_stream(SCStream *stream, dispatch_semaphore_t stopped) {
    [stream stopCaptureWithCompletionHandler:^(NSError *failure) {
        (void)stream;
        if (failure) NSLog(@"ScreenCaptureKit stop failed (%ld)", (long)failure.code);
        if (stopped) dispatch_semaphore_signal(stopped);
    }];
}

int scrap_sck_start(CGDirectDisplayID displayID, size_t width, size_t height, bool cursor,
                    bool letterbox, double throttle, int8_t queueDepth, void **handle) {
    if (width == 0 || height == 0) return CaptureInvalidInput;
    if (@available(macOS 12.3, *)) {
        if (NSClassFromString(@"SCStream") == Nil) return CaptureUnavailable;
        static BOOL registered;
        @synchronized ([ScrapScreenCapture class]) {
            if (!registered) {
                CGError result = CGDisplayRegisterReconfigurationCallback(display_changed, NULL);
                if (result != kCGErrorSuccess) {
                    NSLog(@"ScreenCaptureKit could not observe display changes (%d)", result);
                    return CaptureFailed;
                }
                registered = YES;
            }
        }
        unsigned int generation = atomic_load_explicit(&DisplayGeneration, memory_order_relaxed);
        @autoreleasepool {
            dispatch_semaphore_t ready = dispatch_semaphore_create(0);
            __block SCDisplay *display;
            [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                        onScreenWindowsOnly:YES
                                                           completionHandler:^(SCShareableContent *content, NSError *error) {
                for (SCDisplay *item in content.displays) {
                    if (item.displayID == displayID) {
                        display = item;
                        break;
                    }
                }
                if (error) NSLog(@"ScreenCaptureKit display enumeration failed (%ld)", (long)error.code);
                dispatch_semaphore_signal(ready);
            }];
            if (dispatch_semaphore_wait(ready, dispatch_time(DISPATCH_TIME_NOW, CaptureTimeout)) || !display) {
                return CaptureFailed;
            }

            SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:display excludingWindows:@[]];
            SCStreamConfiguration *config = [SCStreamConfiguration new];
            config.width = width;
            config.height = height;
            config.pixelFormat = kCVPixelFormatType_32BGRA;
            config.showsCursor = cursor;
            if (@available(macOS 14.0, *)) config.preservesAspectRatio = letterbox;
            config.minimumFrameInterval = throttle > 0 ? CMTimeMakeWithSeconds(throttle, NSEC_PER_SEC) : kCMTimeZero;
            config.queueDepth = queueDepth;

            ScrapScreenCapture *capture = [ScrapScreenCapture new];
            capture->_displayGeneration = generation;
            capture->_queue = dispatch_queue_create("com.iskenkenya.scrap.sck", DISPATCH_QUEUE_SERIAL);
            SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:config delegate:capture];
            NSError *error;
            if (![stream addStreamOutput:capture type:SCStreamOutputTypeScreen sampleHandlerQueue:capture->_queue error:&error]) {
                NSLog(@"ScreenCaptureKit stream output failed (%ld)", (long)error.code);
                return CaptureFailed;
            }

            dispatch_semaphore_t started = dispatch_semaphore_create(0);
            __block NSError *startError;
            [stream startCaptureWithCompletionHandler:^(NSError *failure) {
                BOOL stopped;
                @synchronized (capture) {
                    startError = failure;
                    stopped = capture->_stopped;
                    dispatch_semaphore_signal(started);
                }
                if (stopped && !failure) stop_stream(stream, NULL);
            }];
            if (dispatch_semaphore_wait(started, dispatch_time(DISPATCH_TIME_NOW, CaptureTimeout))) {
                @synchronized (capture) {
                    if (dispatch_semaphore_wait(started, DISPATCH_TIME_NOW)) {
                        capture->_stopped = YES;
                        return CaptureFailed;
                    }
                }
            }
            if (startError) {
                NSLog(@"ScreenCaptureKit start failed (%ld)", (long)startError.code);
                return CaptureFailed;
            }
            capture->_stream = stream;
            *handle = (__bridge_retained void *)capture;
            return CaptureOK;
        }
    }
    return CaptureUnavailable;
}

int scrap_sck_frame(void *handle, size_t width, size_t height, void **buffer,
                    const uint8_t **data, size_t *stride, size_t *length) {
    if (@available(macOS 12.3, *)) {
        ScrapScreenCapture *capture = (__bridge ScrapScreenCapture *)handle;
        CVPixelBufferRef image;
        @synchronized (capture) {
            if (capture->_stopped ||
                capture->_displayGeneration != atomic_load_explicit(&DisplayGeneration, memory_order_relaxed)) {
                return CaptureRebuild;
            }
            image = capture->_latest;
            capture->_latest = NULL;
        }
        if (!image) return CaptureIdle;
        if (CVPixelBufferGetWidth(image) != width || CVPixelBufferGetHeight(image) != height) {
            CVPixelBufferRelease(image);
            return CaptureRebuild;
        }
        if (CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
            CVPixelBufferRelease(image);
            return CaptureFailed;
        }
        *buffer = image;
        *data = CVPixelBufferGetBaseAddress(image);
        *stride = CVPixelBufferGetBytesPerRow(image);
        *length = CVPixelBufferGetDataSize(image);
        return CaptureOK;
    }
    return CaptureUnavailable;
}

void scrap_sck_release_frame(void *buffer) {
    CVPixelBufferRef image = buffer;
    CVReturn result = CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
    if (result != kCVReturnSuccess) NSLog(@"ScreenCaptureKit buffer unlock failed (%d)", result);
    CVPixelBufferRelease(image);
}

void scrap_sck_stop(void *handle) {
    if (@available(macOS 12.3, *)) {
        @autoreleasepool {
            ScrapScreenCapture *capture = (__bridge_transfer ScrapScreenCapture *)handle;
            @synchronized (capture) {
                capture->_stopped = YES;
            }
            SCStream *stream = capture->_stream;
            capture->_stream = nil;
            NSError *error;
            if (![stream removeStreamOutput:capture type:SCStreamOutputTypeScreen error:&error]) {
                NSLog(@"ScreenCaptureKit output removal failed (%ld)", (long)error.code);
            }
            dispatch_semaphore_t stopped = dispatch_semaphore_create(0);
            stop_stream(stream, stopped);
            if (dispatch_semaphore_wait(stopped, dispatch_time(DISPATCH_TIME_NOW, CaptureTimeout))) {
                NSLog(@"ScreenCaptureKit stop timed out");
            }
            dispatch_sync(capture->_queue, ^{});
        }
    }
}
