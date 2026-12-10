#import <AppKit/AppKit.h>
#include <stddef.h>
#include <stdint.h>

void fgo_set_macos_dock_icon(const uint8_t *png_bytes, size_t len) {
    if (!png_bytes || len == 0) {
        return;
    }
    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:png_bytes length:len];
        NSImage *image = [[NSImage alloc] initWithData:data];
        if (image != nil) {
            [NSApp setApplicationIconImage:image];
        }
    }
}
