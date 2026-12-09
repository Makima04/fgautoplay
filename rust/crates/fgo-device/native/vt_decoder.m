#import <CoreFoundation/CoreFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <VideoToolbox/VideoToolbox.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef void (*fgo_vt_frame_cb)(
    void *user_ctx,
    const uint8_t *hd_rgb,
    uint32_t hd_w,
    uint32_t hd_h,
    const uint8_t *scaled_rgb,
    uint32_t scaled_w,
    uint32_t scaled_h
);

typedef struct FgoVtDecoder {
    CMVideoFormatDescriptionRef format_desc;
    VTDecompressionSessionRef session;
    VTPixelTransferSessionRef transfer_session;
    CVPixelBufferRef scaled_buf;
    uint32_t target_w;
    uint32_t target_h;
    uint8_t *hd_rgb_scratch;
    size_t hd_rgb_cap;
    uint8_t *scaled_rgb_scratch;
    size_t scaled_rgb_cap;
    fgo_vt_frame_cb callback;
    void *user_ctx;
} FgoVtDecoder;

static void bgra_pixel_buffer_to_rgb(
    CVPixelBufferRef pb,
    uint8_t **scratch,
    size_t *cap,
    uint32_t *out_w,
    uint32_t *out_h
) {
    CVPixelBufferLockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
    uint32_t w = (uint32_t)CVPixelBufferGetWidth(pb);
    uint32_t h = (uint32_t)CVPixelBufferGetHeight(pb);
    size_t stride = CVPixelBufferGetBytesPerRow(pb);
    const uint8_t *base = (const uint8_t *)CVPixelBufferGetBaseAddress(pb);

    size_t needed = (size_t)w * (size_t)h * 3;
    if (*cap < needed) {
        uint8_t *resized = (uint8_t *)realloc(*scratch, needed);
        if (!resized) {
            CVPixelBufferUnlockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
            *out_w = 0;
            *out_h = 0;
            return;
        }
        *scratch = resized;
        *cap = needed;
    }

    uint8_t *dst = *scratch;
    for (uint32_t y = 0; y < h; y++) {
        const uint8_t *row = base + (size_t)y * stride;
        uint8_t *out_row = dst + (size_t)y * (size_t)w * 3;
        for (uint32_t x = 0; x < w; x++) {
            size_t s = (size_t)x * 4;
            size_t d = (size_t)x * 3;
            out_row[d + 0] = row[s + 2]; // R
            out_row[d + 1] = row[s + 1]; // G
            out_row[d + 2] = row[s + 0]; // B
        }
    }

    CVPixelBufferUnlockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
    *out_w = w;
    *out_h = h;
}

static void vt_output_callback(
    void *decompressionOutputRefCon,
    void *sourceFrameRefCon,
    OSStatus status,
    VTDecodeInfoFlags infoFlags,
    CVImageBufferRef imageBuffer,
    CMTime presentationTimeStamp,
    CMTime presentationDuration
) {
    (void)sourceFrameRefCon;
    (void)infoFlags;
    (void)presentationTimeStamp;
    (void)presentationDuration;

    if (status != noErr || !imageBuffer || !decompressionOutputRefCon) {
        return;
    }

    FgoVtDecoder *dec = (FgoVtDecoder *)decompressionOutputRefCon;
    if (!dec->callback) {
        return;
    }

    uint32_t hd_w = 0, hd_h = 0;
    bgra_pixel_buffer_to_rgb(
        imageBuffer,
        &dec->hd_rgb_scratch,
        &dec->hd_rgb_cap,
        &hd_w,
        &hd_h
    );
    if (hd_w == 0 || hd_h == 0) {
        return;
    }

    const uint8_t *scaled_ptr = NULL;
    uint32_t scaled_w = 0, scaled_h = 0;

    // Hardware downscale to target (e.g. 1280x720) when source is exact 16:9 and differs in size.
    int is_16_9 = (hd_w * 9 == hd_h * 16);
    if (dec->transfer_session && dec->scaled_buf && is_16_9 &&
        (hd_w != dec->target_w || hd_h != dec->target_h)) {
        OSStatus xfer = VTPixelTransferSessionTransferImage(
            dec->transfer_session,
            imageBuffer,
            dec->scaled_buf
        );
        if (xfer == noErr) {
            bgra_pixel_buffer_to_rgb(
                dec->scaled_buf,
                &dec->scaled_rgb_scratch,
                &dec->scaled_rgb_cap,
                &scaled_w,
                &scaled_h
            );
            if (scaled_w == dec->target_w && scaled_h == dec->target_h) {
                scaled_ptr = dec->scaled_rgb_scratch;
            }
        }
    }

    dec->callback(
        dec->user_ctx,
        dec->hd_rgb_scratch,
        hd_w,
        hd_h,
        scaled_ptr,
        scaled_w,
        scaled_h
    );
}

static void vt_teardown_session(FgoVtDecoder *dec) {
    if (dec->session) {
        VTDecompressionSessionInvalidate(dec->session);
        CFRelease(dec->session);
        dec->session = NULL;
    }
    if (dec->format_desc) {
        CFRelease(dec->format_desc);
        dec->format_desc = NULL;
    }
}

FgoVtDecoder *fgo_vt_decoder_create(
    uint32_t target_w,
    uint32_t target_h,
    fgo_vt_frame_cb callback,
    void *user_ctx
) {
    FgoVtDecoder *dec = (FgoVtDecoder *)calloc(1, sizeof(FgoVtDecoder));
    if (!dec) {
        return NULL;
    }
    dec->target_w = target_w;
    dec->target_h = target_h;
    dec->callback = callback;
    dec->user_ctx = user_ctx;

    if (target_w > 0 && target_h > 0) {
        OSStatus st = VTPixelTransferSessionCreate(kCFAllocatorDefault, &dec->transfer_session);
        if (st == noErr && dec->transfer_session) {
            VTSessionSetProperty(
                dec->transfer_session,
                kVTPixelTransferPropertyKey_ScalingMode,
                kVTScalingMode_Normal
            );
            CFMutableDictionaryRef attrs = CFDictionaryCreateMutable(
                kCFAllocatorDefault,
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks
            );
            if (attrs) {
                CFDictionarySetValue(
                    attrs,
                    kCVPixelBufferIOSurfacePropertiesKey,
                    @{ }
                );
            }
            CVReturn cv_ret = CVPixelBufferCreate(
                kCFAllocatorDefault,
                (size_t)target_w,
                (size_t)target_h,
                kCVPixelFormatType_32BGRA,
                attrs,
                &dec->scaled_buf
            );
            if (attrs) {
                CFRelease(attrs);
            }
            if (cv_ret != kCVReturnSuccess) {
                dec->scaled_buf = NULL;
            }
        }
    }
    return dec;
}

int32_t fgo_vt_decoder_configure(
    FgoVtDecoder *dec,
    const uint8_t *sps,
    size_t sps_len,
    const uint8_t *pps,
    size_t pps_len
) {
    if (!dec || !sps || sps_len == 0 || !pps || pps_len == 0) {
        return -1;
    }

    vt_teardown_session(dec);

    const uint8_t *param_sets[2] = { sps, pps };
    size_t param_sizes[2] = { sps_len, pps_len };
    CMVideoFormatDescriptionRef fmt = NULL;
    OSStatus st = CMVideoFormatDescriptionCreateFromH264ParameterSets(
        kCFAllocatorDefault,
        2,
        param_sets,
        param_sizes,
        4,
        &fmt
    );
    if (st != noErr || !fmt) {
        return (int32_t)st;
    }

    uint32_t pix_fmt = kCVPixelFormatType_32BGRA;
    CFNumberRef pix_fmt_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &pix_fmt);
    const void *dest_keys[1] = { kCVPixelBufferPixelFormatTypeKey };
    const void *dest_vals[1] = { pix_fmt_num };
    CFDictionaryRef dest_attrs = CFDictionaryCreate(
        kCFAllocatorDefault,
        dest_keys,
        dest_vals,
        1,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(pix_fmt_num);

    VTDecompressionOutputCallbackRecord cb_rec;
    cb_rec.decompressionOutputCallback = vt_output_callback;
    cb_rec.decompressionOutputRefCon = dec;

    VTDecompressionSessionRef session = NULL;
    st = VTDecompressionSessionCreate(
        kCFAllocatorDefault,
        fmt,
        NULL,
        dest_attrs,
        &cb_rec,
        &session
    );
    if (dest_attrs) {
        CFRelease(dest_attrs);
    }
    if (st != noErr || !session) {
        CFRelease(fmt);
        return (int32_t)st;
    }

    VTSessionSetProperty(session, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue);

    dec->format_desc = fmt;
    dec->session = session;
    return 0;
}

int32_t fgo_vt_decoder_decode_avcc(
    FgoVtDecoder *dec,
    const uint8_t *avcc_data,
    size_t avcc_len
) {
    if (!dec || !dec->session || !dec->format_desc || !avcc_data || avcc_len < 5) {
        return -1;
    }

    CMBlockBufferRef block_buf = NULL;
    OSStatus st = CMBlockBufferCreateWithMemoryBlock(
        kCFAllocatorDefault,
        NULL,
        avcc_len,
        kCFAllocatorDefault,
        NULL,
        0,
        avcc_len,
        0,
        &block_buf
    );
    if (st != noErr || !block_buf) {
        return (int32_t)st;
    }

    st = CMBlockBufferReplaceDataBytes(avcc_data, block_buf, 0, avcc_len);
    if (st != noErr) {
        CFRelease(block_buf);
        return (int32_t)st;
    }

    CMSampleBufferRef sample_buf = NULL;
    size_t sample_sizes[1] = { avcc_len };
    st = CMSampleBufferCreateReady(
        kCFAllocatorDefault,
        block_buf,
        dec->format_desc,
        1,
        0,
        NULL,
        1,
        sample_sizes,
        &sample_buf
    );
    CFRelease(block_buf);
    if (st != noErr || !sample_buf) {
        return (int32_t)st;
    }

    VTDecodeInfoFlags flags_out = 0;
    // Synchronous decode (flags = 0) guarantees callback completes before this call returns.
    st = VTDecompressionSessionDecodeFrame(dec->session, sample_buf, 0, NULL, &flags_out);
    CFRelease(sample_buf);
    return (int32_t)st;
}

void fgo_vt_decoder_destroy(FgoVtDecoder *dec) {
    if (!dec) {
        return;
    }
    vt_teardown_session(dec);
    if (dec->transfer_session) {
        VTPixelTransferSessionInvalidate(dec->transfer_session);
        CFRelease(dec->transfer_session);
        dec->transfer_session = NULL;
    }
    if (dec->scaled_buf) {
        CVPixelBufferRelease(dec->scaled_buf);
        dec->scaled_buf = NULL;
    }
    free(dec->hd_rgb_scratch);
    free(dec->scaled_rgb_scratch);
    free(dec);
}
