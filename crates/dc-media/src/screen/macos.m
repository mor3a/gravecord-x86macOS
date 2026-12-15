#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

typedef bool (*GravecordWantFrame)(void *);
typedef void (*GravecordFrame)(void *, const uint8_t *, size_t, uint32_t, uint32_t, size_t);
typedef void (*GravecordClosed)(void *);
typedef void (*GCAudioFrame)(void *, const float *, const float *, size_t);
static void gc_audio(CMSampleBufferRef sample, GCAudioFrame callback, void *context) {
    CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sample);
    const AudioStreamBasicDescription *description = format ?
        CMAudioFormatDescriptionGetStreamBasicDescription(format) : NULL;
    CMItemCount frames = CMSampleBufferGetNumSamples(sample);
    if (!description || description->mFormatID != kAudioFormatLinearPCM ||
        (description->mFormatFlags & kAudioFormatFlagIsFloat) == 0 ||
        (description->mFormatFlags & kAudioFormatFlagIsBigEndian) != 0 ||
        description->mBitsPerChannel != 32 || description->mSampleRate != 48000 ||
        description->mChannelsPerFrame != 2 || frames <= 0) {
        return;
    }
    struct {
        UInt32 count;
        AudioBuffer buffers[2];
    } storage = {0};
    AudioBufferList *buffers = (AudioBufferList *)&storage;
    CMBlockBufferRef block = NULL;
    if (CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sample, NULL, buffers, sizeof(storage), NULL, NULL,
            kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, &block) != noErr) {
        return;
    }
    AudioBuffer first = buffers->mBuffers[0];
    if (first.mData && buffers->mNumberBuffers == 1 && first.mNumberChannels == 2 &&
        first.mDataByteSize >= (size_t)frames * 2 * sizeof(float)) {
        callback(context, first.mData, NULL, frames);
    } else if (first.mData && first.mNumberChannels == 1 && buffers->mNumberBuffers == 2) {
        AudioBuffer second = storage.buffers[1];
        if (second.mData && second.mNumberChannels == 1 &&
            first.mDataByteSize >= (size_t)frames * sizeof(float) &&
            second.mDataByteSize >= (size_t)frames * sizeof(float)) {
            callback(context, first.mData, second.mData, frames);
        }
    }
    if (block) {
        CFRelease(block);
    }
}


API_AVAILABLE(macos(12.3))
@interface GravecordCapture : NSObject <SCStreamOutput, SCStreamDelegate>
@property(strong) SCStream *stream;
@property(strong) dispatch_queue_t queue;
// Callback state is only accessed on queue once the stream has been published.
@property(assign) void *context;
@property(assign) GravecordWantFrame wantFrame;
@property(assign) GravecordFrame frame;
@property(assign) GravecordClosed closed;
@property(assign) GCAudioFrame audio;
- (void)detach;
@end

@implementation GravecordCapture
- (void)detach {
    dispatch_sync(self.queue, ^{ self.context = NULL; });
    [self.stream stopCaptureWithCompletionHandler:nil];
    self.stream = nil;
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    dispatch_async(self.queue, ^{
        if (self.context) {
            self.closed(self.context);
        }
    });
}

- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample
         ofType:(SCStreamOutputType)type {
    if (@available(macOS 13.0, *)) {
        if (type == SCStreamOutputTypeAudio && self.context && self.audio && CMSampleBufferIsValid(sample)) {
            gc_audio(sample, self.audio, self.context);
            return;
        }
    }
    if (type != SCStreamOutputTypeScreen || !self.context || !CMSampleBufferIsValid(sample)) {
        return;
    }
    NSArray *attachments = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, false);
    NSNumber *status = attachments.firstObject[SCStreamFrameInfoStatus];
    if (status && status.integerValue != SCFrameStatusComplete) {
        return;
    }
    CVPixelBufferRef pixel = CMSampleBufferGetImageBuffer(sample);
    if (!pixel || CVPixelBufferGetPixelFormatType(pixel) != kCVPixelFormatType_32BGRA ||
        !self.wantFrame(self.context)) {
        return;
    }
    if (CVPixelBufferLockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        return;
    }
    const uint8_t *base = CVPixelBufferGetBaseAddress(pixel);
    size_t width = CVPixelBufferGetWidth(pixel);
    size_t height = CVPixelBufferGetHeight(pixel);
    if (base && width <= UINT32_MAX && height <= UINT32_MAX) {
        self.frame(self.context, base, CVPixelBufferGetDataSize(pixel), (uint32_t)width,
                   (uint32_t)height, CVPixelBufferGetBytesPerRow(pixel));
    }
    CVPixelBufferUnlockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly);
}
@end

static void report_error(char *message, size_t capacity, NSString *value) {
    if (capacity != 0) {
        strlcpy(message, value.UTF8String ?: "ScreenCaptureKit failed", capacity);
    }
}

void *gravecord_screen_capture_start(uint32_t id, bool is_window, bool cursor, uint32_t fps,
                                     void *context, GravecordWantFrame want, GravecordFrame frame,
                                     GravecordClosed closed, GCAudioFrame audio, char *message, size_t capacity) {
    @autoreleasepool {
        if (@available(macOS 12.3, *)) {
            __block SCShareableContent *content;
            __block NSError *contentError;
            dispatch_semaphore_t ready = dispatch_semaphore_create(0);
            [SCShareableContent getShareableContentExcludingDesktopWindows:YES
                  onScreenWindowsOnly:NO completionHandler:^(SCShareableContent *result, NSError *error) {
                content = result;
                contentError = error;
                dispatch_semaphore_signal(ready);
            }];
            if (dispatch_semaphore_wait(ready, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC))) {
                report_error(message, capacity, @"Timed out looking up screen sources");
                return NULL;
            }
            if (!content) {
                report_error(message, capacity,
                             contentError.localizedDescription ?: @"Screen Recording permission is required");
                return NULL;
            }

            SCContentFilter *filter = nil;
            size_t width = 0;
            size_t height = 0;
            if (is_window) {
                for (SCWindow *window in content.windows) {
                    if (window.windowID == id) {
                        filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:window];
                        width = (size_t)MAX(1, ceil(CGRectGetWidth(window.frame)));
                        height = (size_t)MAX(1, ceil(CGRectGetHeight(window.frame)));
                        break;
                    }
                }
            } else {
                for (SCDisplay *display in content.displays) {
                    if (display.displayID == id) {
                        filter = [[SCContentFilter alloc] initWithDisplay:display excludingWindows:@[]];
                        width = CGDisplayPixelsWide(display.displayID);
                        height = CGDisplayPixelsHigh(display.displayID);
                        break;
                    }
                }
            }
            if (!filter || width == 0 || height == 0) {
                report_error(message, capacity, @"The selected window or display is no longer available");
                return NULL;
            }
            double scale = fmin(1.0, fmin(3840.0 / width, 2160.0 / height));
            SCStreamConfiguration *config = [[SCStreamConfiguration alloc] init];
            config.width = MAX(2, (size_t)(width * scale) & ~(size_t)1);
            config.height = MAX(2, (size_t)(height * scale) & ~(size_t)1);
            config.minimumFrameInterval = CMTimeMake(1, (int32_t)MAX(fps, 1));
            config.pixelFormat = kCVPixelFormatType_32BGRA;
            config.queueDepth = 3;
            config.showsCursor = cursor;
            config.scalesToFit = YES;
            if (@available(macOS 13.0, *)) {
                config.capturesAudio = audio != NULL;
                config.excludesCurrentProcessAudio = YES;
                config.sampleRate = 48000;
                config.channelCount = 2;
            }

            GravecordCapture *capture = [GravecordCapture new];
            capture.queue = dispatch_queue_create("dc-media-screencapturekit", DISPATCH_QUEUE_SERIAL);
            capture.context = context;
            capture.wantFrame = want;
            capture.frame = frame;
            capture.closed = closed;
            capture.audio = audio;
            capture.stream = [[SCStream alloc] initWithFilter:filter configuration:config delegate:capture];
            NSError *outputError = nil;
            if (![capture.stream addStreamOutput:capture type:SCStreamOutputTypeScreen
                              sampleHandlerQueue:capture.queue error:&outputError]) {
                report_error(message, capacity, outputError.localizedDescription);
                [capture detach];
                return NULL;
            }
            if (@available(macOS 13.0, *)) {
                if (audio && ![capture.stream addStreamOutput:capture type:SCStreamOutputTypeAudio sampleHandlerQueue:capture.queue error:&outputError]) {
                    capture.audio = NULL;
                }
            }
            __block NSError *startError;
            dispatch_semaphore_t started = dispatch_semaphore_create(0);
            [capture.stream startCaptureWithCompletionHandler:^(NSError *error) {
                startError = error;
                dispatch_semaphore_signal(started);
            }];
            if (dispatch_semaphore_wait(started, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC))) {
                report_error(message, capacity, @"Timed out starting screen capture");
                [capture detach];
                return NULL;
            }
            if (startError) {
                report_error(message, capacity, startError.localizedDescription);
                [capture detach];
                return NULL;
            }
            return (__bridge_retained void *)capture;
        }
        report_error(message, capacity, @"Screen sharing requires macOS 12.3 or newer");
        return NULL;
    }
}

void gravecord_screen_capture_stop(void *handle) {
    @autoreleasepool {
        if (@available(macOS 12.3, *)) {
            GravecordCapture *capture = (__bridge_transfer GravecordCapture *)handle;
            [capture detach];
        }
    }
}

bool gravecord_screen_has_audio(void *handle) {
    if (@available(macOS 13.0, *)) {
        return ((__bridge GravecordCapture *)handle).audio != NULL;
    }
    return false;
}
