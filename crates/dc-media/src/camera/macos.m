#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <dispatch/dispatch.h>
#include <math.h>
#include <stdint.h>
#include <string.h>

typedef struct {
    const uint8_t *bytes;
    size_t length;
    size_t width;
    size_t height;
    size_t stride;
} GcCameraFrame;

@interface GravecordCameraCapture : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate> {
    CVPixelBufferRef latest;
}
@property(nonatomic, strong) AVCaptureSession *session;
@property(nonatomic, strong) AVCaptureVideoDataOutput *output;
@property(nonatomic, strong) dispatch_queue_t queue;
- (CVPixelBufferRef)takeFrame CF_RETURNS_RETAINED;
@end

@implementation GravecordCameraCapture
- (void)captureOutput:(AVCaptureOutput *)output
    didOutputSampleBuffer:(CMSampleBufferRef)sample
           fromConnection:(AVCaptureConnection *)connection {
    (void)output;
    (void)connection;
    CVPixelBufferRef frame = CMSampleBufferGetImageBuffer(sample);
    if (!frame) return;
    @synchronized (self) {
        if (latest) CFRelease(latest);
        latest = (CVPixelBufferRef)CFRetain(frame);
    }
}

- (CVPixelBufferRef)takeFrame {
    @synchronized (self) {
        CVPixelBufferRef frame = latest;
        latest = NULL;
        return frame;
    }
}

- (void)dealloc {
    if (latest) CFRelease(latest);
}
@end

static NSArray<AVCaptureDevice *> *camera_devices(void) {
    // This includes external and virtual cameras on both pre-Sonoma and current macOS.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    return [AVCaptureDevice devicesWithMediaType:AVMediaTypeVideo];
#pragma clang diagnostic pop
}

void gc_camera_devices(void *context, void (*visit)(void *, const char *, const char *)) {
    @autoreleasepool {
        for (AVCaptureDevice *device in camera_devices()) {
            visit(context, device.uniqueID.UTF8String, device.localizedName.UTF8String);
        }
    }
}

int gc_camera_permission(void) {
    @autoreleasepool {
        switch ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo]) {
            case AVAuthorizationStatusAuthorized: return 1;
            case AVAuthorizationStatusNotDetermined: return 0;
            default: return -1;
        }
    }
}

int gc_camera_request_permission(void) {
    @autoreleasepool {
        id reason = [NSBundle.mainBundle objectForInfoDictionaryKey:@"NSCameraUsageDescription"];
        if (![reason isKindOfClass:NSString.class] || ![reason length]) return 0;
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(BOOL granted) {
            (void)granted;
        }];
        return 1;
    }
}

static void set_error(char *error, size_t capacity, NSString *message) {
    const char *text = message.UTF8String;
    if (capacity && text) strlcpy(error, text, capacity);
}

static void configure_rate(AVCaptureDevice *device, uint32_t fps) {
    double best = 0.0;
    double distance = INFINITY;
    for (AVFrameRateRange *range in device.activeFormat.videoSupportedFrameRateRanges) {
        double rate = fmin(range.maxFrameRate, fmax(range.minFrameRate, fps));
        double candidate = fabs(rate - fps);
        if (rate > 0.0 && candidate < distance) {
            best = rate;
            distance = candidate;
        }
    }
    if (!best || ![device lockForConfiguration:NULL]) return;
    @try {
        CMTime duration = CMTimeMakeWithSeconds(1.0 / best, 600000000);
        AVFrameRateRange *selected = nil;
        for (AVFrameRateRange *range in device.activeFormat.videoSupportedFrameRateRanges) {
            if (best >= range.minFrameRate && best <= range.maxFrameRate) {
                selected = range;
                break;
            }
        }
        if (selected) {
            if (CMTimeCompare(duration, selected.minFrameDuration) < 0) {
                duration = selected.minFrameDuration;
            }
            if (CMTimeCompare(duration, selected.maxFrameDuration) > 0) {
                duration = selected.maxFrameDuration;
            }
            device.activeVideoMinFrameDuration = duration;
            device.activeVideoMaxFrameDuration = duration;
        }
    } @catch (NSException *exception) {
        // A device may change modes during configuration. The Rust worker also caps the frame rate.
        (void)exception;
    } @finally {
        [device unlockForConfiguration];
    }
}

void *gc_camera_open(const char *device_id, size_t width, size_t height, uint32_t fps,
                     char *error, size_t capacity) {
    @autoreleasepool {
        AVCaptureDevice *device = nil;
        if (device_id) {
            NSString *wanted = [NSString stringWithUTF8String:device_id];
            for (AVCaptureDevice *candidate in camera_devices()) {
                if ([candidate.uniqueID isEqualToString:wanted]) {
                    device = candidate;
                    break;
                }
            }
        } else {
            device = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo];
        }
        if (!device) return NULL;

        NSError *inputError = nil;
        AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&inputError];
        if (!input) {
            set_error(error, capacity, inputError.localizedDescription ?: @"The camera could not be opened.");
            return NULL;
        }
        GravecordCameraCapture *capture = [GravecordCameraCapture new];
        capture.session = [AVCaptureSession new];
        capture.output = [AVCaptureVideoDataOutput new];
        capture.queue = dispatch_queue_create("org.gravecord.camera", DISPATCH_QUEUE_SERIAL);
        capture.output.alwaysDiscardsLateVideoFrames = YES;
        capture.output.videoSettings = @{ (id)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA) };

        [capture.session beginConfiguration];
        if (![capture.session canAddInput:input]) {
            [capture.session commitConfiguration];
            set_error(error, capacity, @"The capture session rejected this camera.");
            return NULL;
        }
        [capture.session addInput:input];
        if (![capture.session canAddOutput:capture.output]) {
            [capture.session commitConfiguration];
            set_error(error, capacity, @"The capture session could not deliver video frames.");
            return NULL;
        }
        [capture.session addOutput:capture.output];

        AVCaptureSessionPreset preset = AVCaptureSessionPreset640x480;
        if (width > 1920 || height > 1080) {
            preset = AVCaptureSessionPreset3840x2160;
        } else if (width > 1280 || height > 720) {
            preset = AVCaptureSessionPreset1920x1080;
        } else if (width > 640 || height > 480) {
            preset = AVCaptureSessionPreset1280x720;
        }
        if ([capture.session canSetSessionPreset:preset]) {
            capture.session.sessionPreset = preset;
        }
        [capture.output setSampleBufferDelegate:capture queue:capture.queue];
        [capture.session commitConfiguration];
        configure_rate(device, fps);
        [capture.session startRunning];
        if (!capture.session.isRunning) {
            [capture.output setSampleBufferDelegate:nil queue:NULL];
            dispatch_sync(capture.queue, ^{});
            set_error(error, capacity, @"The camera did not start streaming.");
            return NULL;
        }
        return (__bridge_retained void *)capture;
    }
}

void *gc_camera_latest(void *handle, GcCameraFrame *frame) {
    GravecordCameraCapture *capture = (__bridge GravecordCameraCapture *)handle;
    CVPixelBufferRef buffer = [capture takeFrame];
    if (!buffer) return NULL;
    if (CVPixelBufferGetPixelFormatType(buffer) != kCVPixelFormatType_32BGRA
        || CVPixelBufferLockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        CFRelease(buffer);
        return NULL;
    }
    *frame = (GcCameraFrame){
        .bytes = CVPixelBufferGetBaseAddress(buffer),
        .length = CVPixelBufferGetDataSize(buffer),
        .width = CVPixelBufferGetWidth(buffer),
        .height = CVPixelBufferGetHeight(buffer),
        .stride = CVPixelBufferGetBytesPerRow(buffer),
    };
    return buffer;
}

void gc_camera_release_frame(void *handle) {
    CVPixelBufferRef buffer = handle;
    CVPixelBufferUnlockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly);
    CFRelease(buffer);
}

void gc_camera_close(void *handle) {
    @autoreleasepool {
        GravecordCameraCapture *capture = (__bridge_transfer GravecordCameraCapture *)handle;
        [capture.output setSampleBufferDelegate:nil queue:NULL];
        [capture.session stopRunning];
        dispatch_sync(capture.queue, ^{});
    }
}
