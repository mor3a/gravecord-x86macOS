#import "apple_media.h"
#import <VideoToolbox/VideoToolbox.h>
#include <string.h>

typedef void (*GCEncodedFrame)(void *context, OSStatus status, const uint8_t *data,
                               size_t length, bool keyframe, int64_t timestamp);

typedef struct {
    VTCompressionSessionRef session;
    GCEncodedFrame emit;
    void *context;
    uint32_t width;
    uint32_t height;
    uint32_t fps;
} GCEncoder;

static const uint8_t start_code[] = {0, 0, 0, 1};

static NSData *gc_annex_b(CMSampleBufferRef sample, bool keyframe) {
    CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sample);
    size_t sets = 0;
    int nal_header = 0;
    if (!format || CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            format, 0, NULL, NULL, &sets, &nal_header) != noErr ||
        nal_header < 1 || nal_header > 4) {
        return nil;
    }
    NSMutableData *annex_b = [NSMutableData new];
    if (keyframe) {
        for (size_t i = 0; i < sets; ++i) {
            const uint8_t *set = NULL;
            size_t length = 0;
            if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format, i, &set, &length, NULL, NULL) != noErr || !set || length == 0) {
                return nil;
            }
            [annex_b appendBytes:start_code length:sizeof(start_code)];
            [annex_b appendBytes:set length:length];
        }
    }
    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sample);
    size_t size = block ? CMBlockBufferGetDataLength(block) : 0;
    if (size == 0) {
        return nil;
    }
    char *base = NULL;
    NSMutableData *copy = nil;
    if (!CMBlockBufferIsRangeContiguous(block, 0, size) ||
        CMBlockBufferGetDataPointer(block, 0, NULL, NULL, &base) != noErr || !base) {
        copy = [NSMutableData dataWithLength:size];
        if (CMBlockBufferCopyDataBytes(block, 0, size, copy.mutableBytes) != noErr) {
            return nil;
        }
        base = copy.mutableBytes;
    }
    const uint8_t *bytes = (const uint8_t *)base;
    size_t cursor = 0;
    while (cursor < size) {
        if (size - cursor < (size_t)nal_header) {
            return nil;
        }
        size_t length = 0;
        for (int i = 0; i < nal_header; ++i) {
            length = (length << 8) | bytes[cursor++];
        }
        if (length == 0 || length > size - cursor) {
            return nil;
        }
        [annex_b appendBytes:start_code length:sizeof(start_code)];
        [annex_b appendBytes:bytes + cursor length:length];
        cursor += length;
    }
    return annex_b;
}

static void gc_output(void *ref, void *source, OSStatus status,
                      VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
    (void)source;
    GCEncoder *encoder = ref;
    if (status != noErr) {
        encoder->emit(encoder->context, status, NULL, 0, false, 0);
        return;
    }
    if (!sample || (flags & kVTEncodeInfo_FrameDropped)) {
        return;
    }
    @autoreleasepool {
        NSArray *attachments = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, false);
        NSNumber *not_sync = attachments.firstObject[(__bridge NSString *)kCMSampleAttachmentKey_NotSync];
        bool keyframe = !not_sync.boolValue;
        NSData *annex_b = gc_annex_b(sample, keyframe);
        if (!annex_b) {
            encoder->emit(encoder->context, kVTVideoEncoderMalfunctionErr, NULL, 0, false, 0);
            return;
        }
        CMTime pts = CMTimeConvertScale(CMSampleBufferGetPresentationTimeStamp(sample),
                                        1000000, kCMTimeRoundingMethod_Default);
        encoder->emit(encoder->context, noErr, annex_b.bytes, annex_b.length, keyframe, pts.value);
    }
}

static OSStatus gc_vt_set_number(GCEncoder *encoder, CFStringRef key, uint32_t value) {
    return VTSessionSetProperty(encoder->session, key, (__bridge CFNumberRef)@(value));
}

void gc_vt_destroy(void *handle) {
    GCEncoder *encoder = handle;
    if (encoder->session) {
        VTCompressionSessionCompleteFrames(encoder->session, kCMTimeInvalid);
        VTCompressionSessionInvalidate(encoder->session);
        CFRelease(encoder->session);
    }
    free(encoder);
}

void *gc_vt_start(uint32_t width, uint32_t height, uint32_t fps, uint32_t bitrate,
                  uint32_t gop, bool baseline, GCEncodedFrame emit, void *context, OSStatus *error) {
    @autoreleasepool {
        GCEncoder *encoder = calloc(1, sizeof(*encoder));
        if (!encoder) {
            *error = kVTAllocationFailedErr;
            return NULL;
        }
        encoder->emit = emit;
        encoder->context = context;
        encoder->width = width;
        encoder->height = height;
        encoder->fps = fps;
        NSDictionary *hardware = @{
            (__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: @YES,
        };
        NSDictionary *pixel = @{
            (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
            (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey: @{},
        };
        *error = VTCompressionSessionCreate(NULL, width, height, kCMVideoCodecType_H264,
            (__bridge CFDictionaryRef)hardware, (__bridge CFDictionaryRef)pixel, NULL, gc_output,
            encoder, &encoder->session);
        if (*error != noErr) {
            gc_vt_destroy(encoder);
            return NULL;
        }

        CFStringRef profile = baseline ? kVTProfileLevel_H264_Baseline_AutoLevel : kVTProfileLevel_H264_Main_AutoLevel;
        VTSessionSetProperty(encoder->session, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
        VTSessionSetProperty(encoder->session, kVTCompressionPropertyKey_ColorPrimaries,
                             kCMFormatDescriptionColorPrimaries_SMPTE_C);
        VTSessionSetProperty(encoder->session, kVTCompressionPropertyKey_TransferFunction,
                             kCMFormatDescriptionTransferFunction_ITU_R_709_2);
        VTSessionSetProperty(encoder->session, kVTCompressionPropertyKey_YCbCrMatrix,
                             kCMFormatDescriptionYCbCrMatrix_ITU_R_601_4);
        gc_vt_set_number(encoder, kVTCompressionPropertyKey_ExpectedFrameRate, fps);
        if (gop > 0) {
            gc_vt_set_number(encoder, kVTCompressionPropertyKey_MaxKeyFrameInterval, gop);
        }
        *error = VTSessionSetProperty(encoder->session, kVTCompressionPropertyKey_AllowFrameReordering,
                                     kCFBooleanFalse);
        if (*error == noErr) {
            *error = VTSessionSetProperty(encoder->session, kVTCompressionPropertyKey_ProfileLevel, profile);
        }
        if (*error == noErr) {
            *error = gc_vt_set_number(encoder, kVTCompressionPropertyKey_AverageBitRate, bitrate);
        }
        if (*error == noErr) {
            *error = VTCompressionSessionPrepareToEncodeFrames(encoder->session);
        }
        if (*error != noErr) {
            gc_vt_destroy(encoder);
            return NULL;
        }
        return encoder;
    }
}

OSStatus gc_vt_bitrate(void *handle, uint32_t bitrate) {
    @autoreleasepool {
        return gc_vt_set_number(handle, kVTCompressionPropertyKey_AverageBitRate, bitrate);
    }
}

static OSStatus gc_fill_nv12(CVPixelBufferRef frame, GCEncoder *encoder, const uint8_t *input) {
    CVReturn status = CVPixelBufferLockBaseAddress(frame, 0);
    if (status != kCVReturnSuccess) {
        return status;
    }
    size_t width = encoder->width;
    for (size_t plane = 0; plane < 2; ++plane) {
        uint8_t *target = CVPixelBufferGetBaseAddressOfPlane(frame, plane);
        size_t stride = CVPixelBufferGetBytesPerRowOfPlane(frame, plane);
        size_t rows = plane == 0 ? encoder->height : encoder->height / 2;
        if (!target || stride < width || CVPixelBufferGetHeightOfPlane(frame, plane) < rows) {
            status = kCVReturnInvalidSize;
            break;
        }
        for (size_t row = 0; row < rows; ++row) {
            memcpy(target + row * stride, input, width);
            input += width;
        }
    }
    CVPixelBufferUnlockBaseAddress(frame, 0);
    return status;
}

OSStatus gc_vt_encode(void *handle, const uint8_t *input, bool keyframe, int64_t timestamp) {
    @autoreleasepool {
        GCEncoder *encoder = handle;
        CVPixelBufferPoolRef pool = VTCompressionSessionGetPixelBufferPool(encoder->session);
        if (!pool) {
            return kVTAllocationFailedErr;
        }
        CVPixelBufferRef frame = NULL;
        OSStatus status = CVPixelBufferPoolCreatePixelBuffer(NULL, pool, &frame);
        if (status != noErr) {
            return status;
        }
        status = gc_fill_nv12(frame, encoder, input);
        if (status == noErr) {
            NSDictionary *options = keyframe ? @{
                (__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES,
            } : nil;
            status = VTCompressionSessionEncodeFrame(
                encoder->session, frame, CMTimeMake(timestamp, 1000000), CMTimeMake(1, encoder->fps),
                (__bridge CFDictionaryRef)options, NULL, NULL);
        }
        CVPixelBufferRelease(frame);
        return status;
    }
}
