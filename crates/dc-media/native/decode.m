#import "apple_media.h"
#import <VideoToolbox/VideoToolbox.h>
#include <errno.h>
#include <math.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

enum {
    GCVT_CODEC_H264 = 1,
    GCVT_CODEC_HEVC = 2,
};

enum {
    GCVT_HW_REQUIRE = 0,
    GCVT_HW_ENABLE = 1,
    GCVT_HW_DISABLE = 2,
};

// Bounds pipelined async submissions above max H.264/HEVC DPB depth (16) so
// B-frame reordering cannot deadlock while limiting queued GPU work.
#define GCVT_MAX_IN_FLIGHT 20U
#define GCVT_MAX_QUEUE 24U
#define GCVT_MAX_PIXELS (7680ULL * 4320ULL)
#define GCVT_WAIT_NS 500000000L

typedef struct {
    uint8_t *data;
    size_t len;
    uint32_t width;
    uint32_t height;
    int64_t pts_100ns;
} GCVTFrame;

// Allocated per VTDecompressionSession so tearing down or recreating a session
// never shares mutable state with an older session's callbacks.
typedef struct {
    pthread_mutex_t lock;
    pthread_cond_t cond;
    bool active;
    bool convert_full_to_video;
    bool queue_overflow;
    uint32_t in_flight;
    OSStatus last_error;
    GCVTFrame queue[GCVT_MAX_QUEUE];
    size_t head;
    size_t count;
} GCVTSessionState;

typedef struct {
    int32_t codec;
    int32_t hw_mode;
    bool low_latency;
    bool convert_full_to_video;
    bool want_full_range;
    bool using_hw;
    CMVideoFormatDescriptionRef format;
    VTDecompressionSessionRef session;
    GCVTSessionState *state;
} GCVTDecoder;

static void gc_vtdec_free_queue(GCVTSessionState *state) {
    for (size_t i = 0; i < state->count; ++i) {
        size_t idx = (state->head + i) % GCVT_MAX_QUEUE;
        free(state->queue[idx].data);
        state->queue[idx].data = NULL;
        state->queue[idx].len = 0;
    }
    state->head = 0;
    state->count = 0;
}

static void gc_vtdec_teardown_session(GCVTDecoder *decoder) {
    if (decoder->session) {
        if (decoder->state) {
            pthread_mutex_lock(&decoder->state->lock);
            decoder->state->active = false;
            gc_vtdec_free_queue(decoder->state);
            pthread_cond_broadcast(&decoder->state->cond);
            pthread_mutex_unlock(&decoder->state->lock);
        }
        // Wait for every submitted callback to return before invalidating and
        // freeing `state` so no late callback can touch freed memory.
        VTDecompressionSessionWaitForAsynchronousFrames(decoder->session);
        VTDecompressionSessionInvalidate(decoder->session);
        CFRelease(decoder->session);
        decoder->session = NULL;
    }
    if (decoder->state) {
        pthread_cond_destroy(&decoder->state->cond);
        pthread_mutex_destroy(&decoder->state->lock);
        free(decoder->state);
        decoder->state = NULL;
    }
    if (decoder->format) {
        CFRelease(decoder->format);
        decoder->format = NULL;
    }
    decoder->using_hw = false;
    decoder->want_full_range = false;
}

static void gc_vtdec_record_error(GCVTSessionState *state, OSStatus status) {
    pthread_mutex_lock(&state->lock);
    if (state->active && (state->last_error == noErr || status == kVTInvalidSessionErr)) {
        state->last_error = status;
    }
    pthread_mutex_unlock(&state->lock);
}

static void gc_vtdec_copy_range_scaled(uint8_t *dst, const uint8_t *src, size_t len,
                                       bool is_chroma) {
    uint32_t scale = is_chroma ? 224U : 219U;
    for (size_t i = 0; i < len; ++i) {
        dst[i] = (uint8_t)(16U + ((uint32_t)src[i] * scale + 127U) / 255U);
    }
}

static OSStatus gc_vtdec_pack_nv12(CVPixelBufferRef pixel_buffer, bool convert_full_to_video,
                                   GCVTFrame *out) {
    OSType fmt = CVPixelBufferGetPixelFormatType(pixel_buffer);
    bool is_full_range = false;
    if (fmt == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange) {
        is_full_range = false;
    } else if (fmt == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange) {
        is_full_range = true;
    } else {
        // E.g. 10-bit output when VideoToolbox cannot deliver 8-bit NV12.
        return kVTVideoDecoderUnsupportedDataFormatErr;
    }
    if (!CVPixelBufferIsPlanar(pixel_buffer) || CVPixelBufferGetPlaneCount(pixel_buffer) < 2) {
        return kVTVideoDecoderUnsupportedDataFormatErr;
    }

    CVReturn lock_res = CVPixelBufferLockBaseAddress(pixel_buffer, kCVPixelBufferLock_ReadOnly);
    if (lock_res != kCVReturnSuccess) {
        return lock_res;
    }

    OSStatus status = noErr;
    uint8_t *packed = NULL;
    size_t buf_w = CVPixelBufferGetWidth(pixel_buffer);
    size_t buf_h = CVPixelBufferGetHeight(pixel_buffer);
    size_t y_w = CVPixelBufferGetWidthOfPlane(pixel_buffer, 0);
    size_t y_h = CVPixelBufferGetHeightOfPlane(pixel_buffer, 0);
    size_t y_stride = CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 0);
    const uint8_t *y_base = CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 0);
    size_t uv_w = CVPixelBufferGetWidthOfPlane(pixel_buffer, 1);
    size_t uv_h = CVPixelBufferGetHeightOfPlane(pixel_buffer, 1);
    size_t uv_stride = CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 1);
    const uint8_t *uv_base = CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 1);

    if (!y_base || !uv_base || buf_w == 0 || buf_h == 0 || y_w < buf_w || y_h < buf_h ||
        y_stride < y_w || uv_w == 0 || uv_h == 0 || uv_stride < uv_w * 2) {
        status = kCVReturnInvalidSize;
        goto unlock;
    }

    size_t x0 = 0;
    size_t y0 = 0;
    size_t crop_w = buf_w;
    size_t crop_h = buf_h;
    CGRect clean = CVImageBufferGetCleanRect(pixel_buffer);
    if (isfinite(clean.origin.x) && isfinite(clean.origin.y) && isfinite(clean.size.width) &&
        isfinite(clean.size.height) && clean.size.width >= 1.0 && clean.size.height >= 1.0) {
        long long rx = llround(clean.origin.x);
        long long ry_bottom = llround(clean.origin.y);
        long long rw = llround(clean.size.width);
        long long rh = llround(clean.size.height);
        if (rw > 0 && rh > 0 && rx >= 0 && ry_bottom >= 0 &&
            (uint64_t)rx + (uint64_t)rw <= (uint64_t)buf_w &&
            (uint64_t)ry_bottom + (uint64_t)rh <= (uint64_t)buf_h) {
            x0 = (size_t)rx;
            // CVImageBufferGetCleanRect uses a lower-left origin; convert to top-down rows.
            y0 = buf_h - (size_t)(ry_bottom + rh);
            crop_w = (size_t)rw;
            crop_h = (size_t)rh;
        }
    }
    // Keep crop origin even so NV12 chroma pairs stay aligned with luma.
    x0 &= ~(size_t)1;
    y0 &= ~(size_t)1;

    if (crop_w == 0 || crop_h == 0 || crop_w > UINT32_MAX || crop_h > UINT32_MAX ||
        (uint64_t)crop_w * (uint64_t)crop_h > GCVT_MAX_PIXELS) {
        status = kCVReturnInvalidSize;
        goto unlock;
    }

    size_t uv_x0 = x0 / 2;
    size_t uv_y0 = y0 / 2;
    if (uv_x0 >= uv_w) {
        status = kCVReturnInvalidSize;
        goto unlock;
    }

    size_t chroma_w = (crop_w + 1) / 2;
    size_t chroma_h = (crop_h + 1) / 2;
    if (chroma_w > SIZE_MAX / 2) {
        status = kCVReturnInvalidSize;
        goto unlock;
    }
    size_t chroma_row_bytes = chroma_w * 2;
    if (crop_w > SIZE_MAX / crop_h || chroma_row_bytes > SIZE_MAX / chroma_h) {
        status = kCVReturnInvalidSize;
        goto unlock;
    }
    size_t y_len = crop_w * crop_h;
    size_t uv_len = chroma_row_bytes * chroma_h;
    if (y_len > SIZE_MAX - uv_len) {
        status = kCVReturnInvalidSize;
        goto unlock;
    }
    size_t total = y_len + uv_len;

    packed = malloc(total);
    if (!packed) {
        status = kVTAllocationFailedErr;
        goto unlock;
    }

    bool scale_range = convert_full_to_video && is_full_range;
    uint8_t *dst_y = packed;
    for (size_t row = 0; row < crop_h; ++row) {
        const uint8_t *src = y_base + (y0 + row) * y_stride + x0;
        if (scale_range) {
            gc_vtdec_copy_range_scaled(dst_y + row * crop_w, src, crop_w, false);
        } else {
            memcpy(dst_y + row * crop_w, src, crop_w);
        }
    }

    uint8_t *dst_uv = packed + y_len;
    size_t avail_pairs = uv_w - uv_x0;
    size_t copy_pairs = chroma_w < avail_pairs ? chroma_w : avail_pairs;
    size_t copy_bytes = copy_pairs * 2;
    for (size_t row = 0; row < chroma_h; ++row) {
        size_t src_row = (uv_y0 + row < uv_h) ? (uv_y0 + row) : (uv_h - 1);
        const uint8_t *src = uv_base + src_row * uv_stride + uv_x0 * 2;
        uint8_t *dst = dst_uv + row * chroma_row_bytes;
        if (scale_range) {
            gc_vtdec_copy_range_scaled(dst, src, copy_bytes, true);
        } else {
            memcpy(dst, src, copy_bytes);
        }
        if (copy_pairs < chroma_w) {
            uint8_t cb = dst[copy_bytes - 2];
            uint8_t cr = dst[copy_bytes - 1];
            for (size_t p = copy_pairs; p < chroma_w; ++p) {
                dst[p * 2] = cb;
                dst[p * 2 + 1] = cr;
            }
        }
    }

    out->data = packed;
    out->len = total;
    out->width = (uint32_t)crop_w;
    out->height = (uint32_t)crop_h;
    packed = NULL;

unlock:
    CVPixelBufferUnlockBaseAddress(pixel_buffer, kCVPixelBufferLock_ReadOnly);
    free(packed);
    return status;
}

static void gc_vtdec_output_callback(void *decompression_output_ref_con,
                                     void *source_frame_ref_con, OSStatus status,
                                     VTDecodeInfoFlags info_flags, CVImageBufferRef image_buffer,
                                     CMTime presentation_time_stamp,
                                     CMTime presentation_duration) {
    (void)source_frame_ref_con;
    (void)presentation_duration;
    GCVTSessionState *state = (GCVTSessionState *)decompression_output_ref_con;
    if (!state) {
        return;
    }

    pthread_mutex_lock(&state->lock);
    bool active = state->active;
    if (state->in_flight > 0) {
        state->in_flight--;
    }
    if (active && status != noErr &&
        (state->last_error == noErr || status == kVTInvalidSessionErr)) {
        state->last_error = status;
    }
    pthread_cond_broadcast(&state->cond);
    pthread_mutex_unlock(&state->lock);

    if (!active || status != noErr) {
        return;
    }
    if (!image_buffer || (info_flags & kVTDecodeInfo_FrameDropped)) {
        return;
    }

    GCVTFrame frame = {0};
    OSStatus pack_status =
        gc_vtdec_pack_nv12(image_buffer, state->convert_full_to_video, &frame);
    if (pack_status != noErr) {
        gc_vtdec_record_error(state, pack_status);
        return;
    }

    int64_t pts_100ns = 0;
    if (CMTIME_IS_NUMERIC(presentation_time_stamp)) {
        CMTime scaled =
            CMTimeConvertScale(presentation_time_stamp, 10000000, kCMTimeRoundingMethod_Default);
        if (CMTIME_IS_NUMERIC(scaled)) {
            pts_100ns = scaled.value;
        }
    }
    frame.pts_100ns = pts_100ns;

    pthread_mutex_lock(&state->lock);
    if (!state->active) {
        free(frame.data);
    } else if (state->count >= GCVT_MAX_QUEUE) {
        free(frame.data);
        state->queue_overflow = true;
    } else {
        size_t tail = (state->head + state->count) % GCVT_MAX_QUEUE;
        state->queue[tail] = frame;
        state->count++;
        pthread_cond_broadcast(&state->cond);
    }
    pthread_mutex_unlock(&state->lock);
}

bool gc_vtdec_hw_supported(int32_t codec) {
    switch (codec) {
    case GCVT_CODEC_H264:
        return VTIsHardwareDecodeSupported(kCMVideoCodecType_H264);
    case GCVT_CODEC_HEVC:
        return VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC);
    default:
        return false;
    }
}

void *gc_vtdec_create(int32_t codec, int32_t hw_mode, bool low_latency,
                      bool convert_full_to_video) {
    if (codec != GCVT_CODEC_H264 && codec != GCVT_CODEC_HEVC) {
        return NULL;
    }
    GCVTDecoder *decoder = calloc(1, sizeof(*decoder));
    if (!decoder) {
        return NULL;
    }
    decoder->codec = codec;
    decoder->hw_mode = hw_mode;
    decoder->low_latency = low_latency;
    decoder->convert_full_to_video = convert_full_to_video;
    return decoder;
}

OSStatus gc_vtdec_configure(void *handle, const uint8_t *const *ps_ptrs, const size_t *ps_sizes,
                            size_t ps_count, bool want_full_range, bool *using_hw_out,
                            bool *recreated_out) {
    GCVTDecoder *decoder = (GCVTDecoder *)handle;
    if (!decoder || !ps_ptrs || !ps_sizes) {
        return kVTParameterErr;
    }
    if ((decoder->codec == GCVT_CODEC_H264 && ps_count < 2) ||
        (decoder->codec == GCVT_CODEC_HEVC && ps_count < 3)) {
        return kVTParameterErr;
    }
    @autoreleasepool {
        CMVideoFormatDescriptionRef new_desc = NULL;
        OSStatus status = noErr;
        if (decoder->codec == GCVT_CODEC_H264) {
            status = CMVideoFormatDescriptionCreateFromH264ParameterSets(
                NULL, ps_count, ps_ptrs, ps_sizes, 4, &new_desc);
        } else {
            status = CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                NULL, ps_count, ps_ptrs, ps_sizes, 4, NULL, &new_desc);
        }
        if (status != noErr || !new_desc) {
            return status != noErr ? status : kVTFormatDescriptionChangeNotSupportedErr;
        }

        if (decoder->session && decoder->format && decoder->want_full_range == want_full_range) {
            if (CMFormatDescriptionEqual(decoder->format, new_desc)) {
                CFRelease(new_desc);
                if (using_hw_out) {
                    *using_hw_out = decoder->using_hw;
                }
                if (recreated_out) {
                    *recreated_out = false;
                }
                return noErr;
            }
            if (VTDecompressionSessionCanAcceptFormatDescription(decoder->session, new_desc)) {
                CFRelease(decoder->format);
                decoder->format = new_desc;
                if (using_hw_out) {
                    *using_hw_out = decoder->using_hw;
                }
                if (recreated_out) {
                    *recreated_out = false;
                }
                return noErr;
            }
        }

        gc_vtdec_teardown_session(decoder);

        GCVTSessionState *state = calloc(1, sizeof(*state));
        if (!state) {
            CFRelease(new_desc);
            return kVTAllocationFailedErr;
        }
        if (pthread_mutex_init(&state->lock, NULL) != 0) {
            free(state);
            CFRelease(new_desc);
            return kVTAllocationFailedErr;
        }
        if (pthread_cond_init(&state->cond, NULL) != 0) {
            pthread_mutex_destroy(&state->lock);
            free(state);
            CFRelease(new_desc);
            return kVTAllocationFailedErr;
        }
        state->active = true;
        state->convert_full_to_video = decoder->convert_full_to_video && !want_full_range;

        NSDictionary *spec = nil;
        if (decoder->hw_mode == GCVT_HW_REQUIRE) {
            spec = @{
                (__bridge NSString *)
                kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: @YES,
            };
        } else if (decoder->hw_mode == GCVT_HW_ENABLE) {
            spec = @{
                (__bridge NSString *)
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: @YES,
            };
        } else {
            spec = @{
                (__bridge NSString *)
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: @NO,
            };
        }

        OSType pix_fmt = want_full_range ? kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
                                         : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        NSMutableDictionary *pixel_attrs = [NSMutableDictionary dictionaryWithObject:@(pix_fmt)
                                                                              forKey:(__bridge NSString *)
                                                                                         kCVPixelBufferPixelFormatTypeKey];
        if (decoder->hw_mode != GCVT_HW_DISABLE) {
            pixel_attrs[(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey] = @{};
        }

        VTDecompressionOutputCallbackRecord callback = {
            .decompressionOutputCallback = gc_vtdec_output_callback,
            .decompressionOutputRefCon = state,
        };
        VTDecompressionSessionRef session = NULL;
        status = VTDecompressionSessionCreate(NULL, new_desc, (__bridge CFDictionaryRef)spec,
                                              (__bridge CFDictionaryRef)pixel_attrs, &callback,
                                              &session);
        if (status != noErr || !session) {
            pthread_cond_destroy(&state->cond);
            pthread_mutex_destroy(&state->lock);
            free(state);
            CFRelease(new_desc);
            return status != noErr ? status : kVTVideoDecoderMalfunctionErr;
        }

        VTSessionSetProperty(session, kVTDecompressionPropertyKey_RealTime,
                             decoder->low_latency ? kCFBooleanTrue : kCFBooleanFalse);

        bool using_hw = false;
        CFTypeRef hw_value = NULL;
        if (VTSessionCopyProperty(session,
                                  kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
                                  NULL, &hw_value) == noErr &&
            hw_value) {
            if (CFGetTypeID(hw_value) == CFBooleanGetTypeID()) {
                using_hw = CFBooleanGetValue((CFBooleanRef)hw_value);
            }
            CFRelease(hw_value);
        }

        decoder->format = new_desc;
        decoder->session = session;
        decoder->state = state;
        decoder->want_full_range = want_full_range;
        decoder->using_hw = using_hw;
        if (using_hw_out) {
            *using_hw_out = using_hw;
        }
        if (recreated_out) {
            *recreated_out = true;
        }
        return noErr;
    }
}

OSStatus gc_vtdec_decode(void *handle, const uint8_t *data, size_t len, int64_t pts_100ns,
                         bool is_keyframe) {
    GCVTDecoder *decoder = (GCVTDecoder *)handle;
    if (!decoder || !decoder->session || !decoder->state || !decoder->format) {
        return kVTInvalidSessionErr;
    }
    if (!data || len == 0) {
        return kVTParameterErr;
    }
    GCVTSessionState *state = decoder->state;
    if (!decoder->low_latency) {
        pthread_mutex_lock(&state->lock);
        while (state->active && state->last_error == noErr &&
               state->in_flight >= GCVT_MAX_IN_FLIGHT) {
            struct timespec deadline = {0};
            if (clock_gettime(CLOCK_REALTIME, &deadline) != 0) {
                break;
            }
            deadline.tv_nsec += GCVT_WAIT_NS;
            if (deadline.tv_nsec >= 1000000000L) {
                deadline.tv_sec += 1;
                deadline.tv_nsec -= 1000000000L;
            }
            if (pthread_cond_timedwait(&state->cond, &state->lock, &deadline) == ETIMEDOUT) {
                break;
            }
        }
        OSStatus prior_err = state->last_error;
        pthread_mutex_unlock(&state->lock);
        if (prior_err == kVTInvalidSessionErr) {
            return prior_err;
        }
    }

    CMBlockBufferRef block = NULL;
    OSStatus status = CMBlockBufferCreateWithMemoryBlock(
        NULL, NULL, len, NULL, NULL, 0, len, kCMBlockBufferAssureMemoryNowFlag, &block);
    if (status != noErr || !block) {
        return status != noErr ? status : kVTAllocationFailedErr;
    }
    status = CMBlockBufferReplaceDataBytes(data, block, 0, len);
    if (status != noErr) {
        CFRelease(block);
        return status;
    }

    CMSampleTimingInfo timing = {
        .duration = kCMTimeInvalid,
        .presentationTimeStamp = CMTimeMake(pts_100ns, 10000000),
        .decodeTimeStamp = kCMTimeInvalid,
    };
    size_t sample_size = len;
    CMSampleBufferRef sample = NULL;
    status = CMSampleBufferCreateReady(kCFAllocatorDefault, block, decoder->format, 1, 1, &timing,
                                       1, &sample_size, &sample);
    CFRelease(block);
    if (status != noErr || !sample) {
        return status != noErr ? status : kVTAllocationFailedErr;
    }

    if (!is_keyframe) {
        CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sample, true);
        if (attachments && CFArrayGetCount(attachments) > 0) {
            CFMutableDictionaryRef dict =
                (CFMutableDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
            if (dict) {
                CFDictionarySetValue(dict, kCMSampleAttachmentKey_NotSync, kCFBooleanTrue);
            }
        }
    }

    pthread_mutex_lock(&state->lock);
    state->in_flight++;
    pthread_mutex_unlock(&state->lock);

    VTDecodeFrameFlags flags =
        decoder->low_latency ? 0 : kVTDecodeFrame_EnableAsynchronousDecompression;
    VTDecodeInfoFlags info_flags = 0;
    status = VTDecompressionSessionDecodeFrame(decoder->session, sample, flags, NULL, &info_flags);
    CFRelease(sample);
    if (status != noErr) {
        // VideoToolbox guarantees no output callback runs when DecodeFrame fails synchronously.
        pthread_mutex_lock(&state->lock);
        if (state->in_flight > 0) {
            state->in_flight--;
        }
        pthread_cond_broadcast(&state->cond);
        pthread_mutex_unlock(&state->lock);
    }
    return status;
}

OSStatus gc_vtdec_finish(void *handle) {
    GCVTDecoder *decoder = (GCVTDecoder *)handle;
    if (!decoder || !decoder->session) {
        return noErr;
    }
    OSStatus s1 = VTDecompressionSessionFinishDelayedFrames(decoder->session);
    OSStatus s2 = VTDecompressionSessionWaitForAsynchronousFrames(decoder->session);
    return s1 != noErr ? s1 : s2;
}

bool gc_vtdec_pop_frame(void *handle, GCVTFrame *out) {
    GCVTDecoder *decoder = (GCVTDecoder *)handle;
    if (!decoder || !decoder->state || !out) {
        return false;
    }
    GCVTSessionState *state = decoder->state;
    pthread_mutex_lock(&state->lock);
    if (state->count == 0) {
        pthread_mutex_unlock(&state->lock);
        return false;
    }
    *out = state->queue[state->head];
    state->queue[state->head].data = NULL;
    state->queue[state->head].len = 0;
    state->head = (state->head + 1) % GCVT_MAX_QUEUE;
    state->count--;
    pthread_cond_broadcast(&state->cond);
    pthread_mutex_unlock(&state->lock);
    return true;
}

void gc_vtdec_free_frame(uint8_t *data) {
    free(data);
}

OSStatus gc_vtdec_take_error(void *handle, bool *overflow_out) {
    GCVTDecoder *decoder = (GCVTDecoder *)handle;
    if (!decoder || !decoder->state) {
        if (overflow_out) {
            *overflow_out = false;
        }
        return noErr;
    }
    GCVTSessionState *state = decoder->state;
    pthread_mutex_lock(&state->lock);
    OSStatus err = state->last_error;
    state->last_error = noErr;
    if (overflow_out) {
        *overflow_out = state->queue_overflow;
        state->queue_overflow = false;
    }
    pthread_mutex_unlock(&state->lock);
    return err;
}

void gc_vtdec_flush(void *handle) {
    GCVTDecoder *decoder = (GCVTDecoder *)handle;
    if (!decoder) {
        return;
    }
    gc_vtdec_teardown_session(decoder);
}

void gc_vtdec_destroy(void *handle) {
    GCVTDecoder *decoder = (GCVTDecoder *)handle;
    if (!decoder) {
        return;
    }
    gc_vtdec_teardown_session(decoder);
    free(decoder);
}
