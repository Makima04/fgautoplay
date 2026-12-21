#import <Accelerate/Accelerate.h>
#import <CoreFoundation/CoreFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <VideoToolbox/VideoToolbox.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef void (*fgo_vt_frame_cb)(
    void *user_ctx,
    void *cv_pixel_buffer,
    uint32_t width,
    uint32_t height
);

typedef struct FgoVtDecoder {
    CMVideoFormatDescriptionRef format_desc;
    VTDecompressionSessionRef session;
    fgo_vt_frame_cb callback;
    void *user_ctx;
} FgoVtDecoder;

void fgo_vt_pixel_buffer_retain(void *pb) {
    if (pb) {
        CFRetain((CFTypeRef)pb);
    }
}

void fgo_vt_pixel_buffer_release(void *pb) {
    if (pb) {
        CFRelease((CFTypeRef)pb);
    }
}

/// CPU readback only. Produce RGB directly for detection, RGBA for exports.
int32_t fgo_vt_pixel_buffer_read(
    void *pb_void,
    uint32_t channels,
    uint8_t *dst_buf,
    size_t dst_cap,
    uint32_t *out_w,
    uint32_t *out_h
) {
    if (!pb_void || !dst_buf || !out_w || !out_h || (channels != 3 && channels != 4)) {
        return -1;
    }
    CVPixelBufferRef src_pb = (CVPixelBufferRef)pb_void;
    uint32_t w = (uint32_t)CVPixelBufferGetWidth(src_pb);
    uint32_t h = (uint32_t)CVPixelBufferGetHeight(src_pb);
    size_t dst_stride = (size_t)w * channels;
    if (w == 0 || h == 0 || dst_stride > dst_cap / h) {
        *out_w = w;
        *out_h = h;
        return -2;
    }

    CVPixelBufferRef bgra_pb = NULL;
    int release_bgra = 0;

    if (CVPixelBufferGetPixelFormatType(src_pb) == kCVPixelFormatType_32BGRA) {
        bgra_pb = src_pb;
    } else {
        VTPixelTransferSessionRef xfer = NULL;
        OSStatus st = VTPixelTransferSessionCreate(kCFAllocatorDefault, &xfer);
        if (st != noErr || !xfer) {
            return (int32_t)st;
        }
        CVReturn cv_ret = CVPixelBufferCreate(
            kCFAllocatorDefault,
            (size_t)w,
            (size_t)h,
            kCVPixelFormatType_32BGRA,
            NULL,
            &bgra_pb
        );
        if (cv_ret != kCVReturnSuccess || !bgra_pb) {
            VTPixelTransferSessionInvalidate(xfer);
            CFRelease(xfer);
            return (int32_t)cv_ret;
        }
        st = VTPixelTransferSessionTransferImage(xfer, src_pb, bgra_pb);
        VTPixelTransferSessionInvalidate(xfer);
        CFRelease(xfer);
        if (st != noErr) {
            CVPixelBufferRelease(bgra_pb);
            return (int32_t)st;
        }
        release_bgra = 1;
    }

    CVReturn lock = CVPixelBufferLockBaseAddress(bgra_pb, kCVPixelBufferLock_ReadOnly);
    if (lock != kCVReturnSuccess) {
        if (release_bgra) CVPixelBufferRelease(bgra_pb);
        return (int32_t)lock;
    }
    size_t stride = CVPixelBufferGetBytesPerRow(bgra_pb);
    void *base = CVPixelBufferGetBaseAddress(bgra_pb);

    vImage_Buffer src = {
        .data = base,
        .height = (vImagePixelCount)h,
        .width = (vImagePixelCount)w,
        .rowBytes = stride,
    };
    vImage_Buffer dst = {
        .data = dst_buf,
        .height = (vImagePixelCount)h,
        .width = (vImagePixelCount)w,
        .rowBytes = dst_stride,
    };
    const uint8_t permute_map[4] = { 2, 1, 0, 3 };
    vImage_Error err = channels == 3
        ? vImageConvert_BGRA8888toRGB888(&src, &dst, kvImageNoFlags)
        : vImagePermuteChannels_ARGB8888(&src, &dst, permute_map, kvImageNoFlags);
    if (err != kvImageNoError) {
        const uint8_t *src_bytes = (const uint8_t *)base;
        for (uint32_t y = 0; y < h; y++) {
            const uint8_t *row = src_bytes + (size_t)y * stride;
            uint8_t *out_row = dst_buf + (size_t)y * dst_stride;
            for (uint32_t x = 0; x < w; x++) {
                size_t p = (size_t)x * 4;
                size_t q = (size_t)x * channels;
                out_row[q + 0] = row[p + 2];
                out_row[q + 1] = row[p + 1];
                out_row[q + 2] = row[p + 0];
                if (channels == 4) out_row[q + 3] = 0xFF;
            }
        }
    }

    CVPixelBufferUnlockBaseAddress(bgra_pb, kCVPixelBufferLock_ReadOnly);
    if (release_bgra) {
        CVPixelBufferRelease(bgra_pb);
    }

    *out_w = w;
    *out_h = h;
    return 0;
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

    uint32_t w = (uint32_t)CVPixelBufferGetWidth(imageBuffer);
    uint32_t h = (uint32_t)CVPixelBufferGetHeight(imageBuffer);
    if (w == 0 || h == 0) {
        return;
    }

    // Zero-copy handoff: retain the hardware-decoded NV12 CVPixelBuffer and pass directly to Rust.
    CFRetain(imageBuffer);
    dec->callback(dec->user_ctx, (void *)imageBuffer, w, h);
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
    fgo_vt_frame_cb callback,
    void *user_ctx
) {
    FgoVtDecoder *dec = (FgoVtDecoder *)calloc(1, sizeof(FgoVtDecoder));
    if (!dec) {
        return NULL;
    }
    dec->callback = callback;
    dec->user_ctx = user_ctx;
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

    // Native VideoToolbox NV12 full-range (`420f`) backed by IOSurface + Metal compatibility:
    // directly accepted by GPUI's `gpui::surface(CVPixelBuffer)` for zero-copy Metal rendering.
    NSDictionary *dest_attrs = @{
        (id)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange),
        (id)kCVPixelBufferIOSurfacePropertiesKey: @{},
        (id)kCVPixelBufferMetalCompatibilityKey: @YES,
    };

    VTDecompressionOutputCallbackRecord cb_rec;
    cb_rec.decompressionOutputCallback = vt_output_callback;
    cb_rec.decompressionOutputRefCon = dec;

    VTDecompressionSessionRef session = NULL;
    st = VTDecompressionSessionCreate(
        kCFAllocatorDefault,
        fmt,
        NULL,
        (__bridge CFDictionaryRef)dest_attrs,
        &cb_rec,
        &session
    );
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
    free(dec);
}
