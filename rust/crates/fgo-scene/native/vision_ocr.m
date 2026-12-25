#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Vision/Vision.h>
#include <stdlib.h>
#include <string.h>

static char *fgo_vision_ocr_impl(
    const uint8_t *rgba,
    int width,
    int height,
    VNRequestTextRecognitionLevel level,
    NSArray<NSString *> *languages,
    float min_text_height
) {
    if (!rgba || width <= 0 || height <= 0) {
        return strdup("[]");
    }
    @autoreleasepool {
        size_t bytes_per_row = (size_t)width * 4;
        size_t total_bytes = bytes_per_row * (size_t)height;
        CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
        if (!cs) {
            return strdup("[]");
        }
        CGDataProviderRef provider = CGDataProviderCreateWithData(NULL, rgba, total_bytes, NULL);
        if (!provider) {
            CGColorSpaceRelease(cs);
            return strdup("[]");
        }
        CGImageRef cg_image = CGImageCreate(
            (size_t)width,
            (size_t)height,
            8,
            32,
            bytes_per_row,
            cs,
            (CGBitmapInfo)(kCGBitmapByteOrderDefault | kCGImageAlphaNoneSkipLast),
            provider,
            NULL,
            false,
            kCGRenderingIntentDefault
        );
        CGDataProviderRelease(provider);
        CGColorSpaceRelease(cs);
        if (!cg_image) {
            return strdup("[]");
        }

        VNRecognizeTextRequest *request = [[VNRecognizeTextRequest alloc] init];
        request.recognitionLevel = level;
        request.recognitionLanguages = languages;
        request.usesLanguageCorrection = NO;
        request.minimumTextHeight = min_text_height;

        VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCGImage:cg_image options:@{}];
        NSError *error = nil;
        BOOL ok = [handler performRequests:@[request] error:&error];
        CGImageRelease(cg_image);

        NSMutableArray *out = [NSMutableArray array];
        if (!ok && error) {
            fprintf(stderr, "[fgo-vision-ocr] performRequests failed: %s\n", error.description.UTF8String);
        }
        if (ok && request.results) {
            for (VNRecognizedTextObservation *obs in request.results) {
                NSArray<VNRecognizedText *> *cands = [obs topCandidates:1];
                if (cands.count == 0) {
                    continue;
                }
                VNRecognizedText *best = cands[0];
                CGRect box = obs.boundingBox;
                double x0 = box.origin.x * (double)width;
                double x1 = (box.origin.x + box.size.width) * (double)width;
                double y0 = (1.0 - box.origin.y - box.size.height) * (double)height;
                double y1 = (1.0 - box.origin.y) * (double)height;
                [out addObject:@{
                    @"text": best.string ?: @"",
                    @"score": @(best.confidence),
                    @"x0": @(x0),
                    @"y0": @(y0),
                    @"x1": @(x1),
                    @"y1": @(y1),
                }];
            }
        }

        NSData *json = [NSJSONSerialization dataWithJSONObject:out options:0 error:nil];
        if (!json) {
            return strdup("[]");
        }
        NSString *str = [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding];
        if (!str) {
            return strdup("[]");
        }
        const char *utf8 = [str UTF8String];
        return utf8 ? strdup(utf8) : strdup("[]");
    }
}

char *fgo_vision_ocr_rgba(const uint8_t *rgba, int width, int height) {
    return fgo_vision_ocr_impl(
        rgba,
        width,
        height,
        VNRequestTextRecognitionLevelAccurate,
        @[@"zh-Hans", @"en-US"],
        0.03f
    );
}

char *fgo_vision_ocr_accurate_en_rgba(const uint8_t *rgba, int width, int height) {
    return fgo_vision_ocr_impl(
        rgba,
        width,
        height,
        VNRequestTextRecognitionLevelAccurate,
        @[@"en-US"],
        0.01f
    );
}

char *fgo_vision_ocr_digits_rgba(const uint8_t *rgba, int width, int height) {
    return fgo_vision_ocr_impl(
        rgba,
        width,
        height,
        VNRequestTextRecognitionLevelFast,
        @[@"en-US"],
        0.02f
    );
}

void fgo_vision_free(char *ptr) {
    if (ptr) {
        free(ptr);
    }
}
