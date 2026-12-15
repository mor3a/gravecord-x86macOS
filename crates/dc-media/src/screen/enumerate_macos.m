#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <dispatch/dispatch.h>
#include <math.h>
#include <stdint.h>

typedef void (*SourceCallback)(void *, uint32_t, uint32_t, uint32_t, uint32_t, uint32_t, const char *);

typedef struct {
    uint32_t pid;
    uint32_t width;
    uint32_t height;
} WindowDetails;

static bool window_details(NSDictionary *window, WindowDetails *details) {
    CGRect bounds;
    NSDictionary *bounds_info = window[(__bridge NSString *)kCGWindowBounds];
    if (!bounds_info || !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)bounds_info, &bounds)) {
        return false;
    }
    CGFloat width = ceil(bounds.size.width);
    CGFloat height = ceil(bounds.size.height);
    if (!(width > 0 && width <= UINT32_MAX && height > 0 && height <= UINT32_MAX)) {
        return false;
    }
    details->pid = [window[(__bridge NSString *)kCGWindowOwnerPID] unsignedIntValue];
    details->width = (uint32_t)width;
    details->height = (uint32_t)height;
    return details->pid != 0;
}

bool dc_macos_window_details(uint32_t id, WindowDetails *details) {
    if (id == kCGNullWindowID) {
        return false;
    }
    @autoreleasepool {
        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, id));
        return windows.count != 0 && window_details(windows.firstObject, details);
    }
}

static uint32_t display_refresh_rate(CGDirectDisplayID id) {
    CGDisplayModeRef mode = CGDisplayCopyDisplayMode(id);
    if (!mode) {
        return 0;
    }
    double refresh = CGDisplayModeGetRefreshRate(mode);
    CGDisplayModeRelease(mode);
    return (uint32_t)lround(refresh);
}

int32_t dc_macos_enumerate_sources(SourceCallback callback, void *context) {
    @autoreleasepool {
        if (@available(macOS 10.15, *)) {
            if (!CGPreflightScreenCaptureAccess()) {
                static dispatch_once_t requested;
                dispatch_once(&requested, ^{
                    CGRequestScreenCaptureAccess();
                });
                if (!CGPreflightScreenCaptureAccess()) {
                    return 1;
                }
            }
        }

        CGDirectDisplayID displays[64];
        uint32_t display_count = 0;
        if (CGGetActiveDisplayList(64, displays, &display_count) != kCGErrorSuccess) {
            return 2;
        }
        for (uint32_t i = 0; i < display_count; ++i) {
            CGDirectDisplayID id = displays[i];
            NSString *name = [NSString stringWithFormat:@"Screen %u", i + 1];
            callback(context, id, 0, (uint32_t)CGDisplayPixelsWide(id), (uint32_t)CGDisplayPixelsHigh(id),
                     display_refresh_rate(id), name.UTF8String);
        }

        NSArray<NSDictionary *> *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
        if (!windows) {
            return 2;
        }
        for (NSDictionary *window in windows) {
            WindowDetails details;
            if ([window[(__bridge NSString *)kCGWindowLayer] intValue] != 0 ||
                [window[(__bridge NSString *)kCGWindowSharingState] intValue] == kCGWindowSharingNone ||
                !window_details(window, &details)) {
                continue;
            }
            uint32_t id = [window[(__bridge NSString *)kCGWindowNumber] unsignedIntValue];
            NSString *name = window[(__bridge NSString *)kCGWindowName];
            if (name.length == 0) {
                name = window[(__bridge NSString *)kCGWindowOwnerName];
            }
            const char *utf8_name = name.UTF8String;
            if (id != kCGNullWindowID && utf8_name) {
                callback(context, id, details.pid, details.width, details.height, 0, utf8_name);
            }
        }
        return 0;
    }
}
