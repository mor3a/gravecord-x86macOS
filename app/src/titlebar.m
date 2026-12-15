// AppKit owns this material layer. GPUI continues to draw and hit-test every control above it.
#import <AppKit/AppKit.h>

// The Intel builder may use an SDK predating macOS 26. Resolve the class at runtime.
@protocol GravecordGlass
@property(nonatomic) CGFloat cornerRadius;
@property(nonatomic, strong) NSView *contentView;
@end

bool gc_install_titlebar_glass(void *rawView) {
    if (![NSThread isMainThread] || !rawView ||
        NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency) return false;
    if (@available(macOS 26.0, *)) {
        Class glassClass = NSClassFromString(@"NSGlassEffectView");
        NSView *renderer = (__bridge NSView *)rawView;
        NSView *parent = renderer.superview;
        if (!glassClass || !parent || !renderer.window) return false;

        const CGFloat height = 32;
        NSRect bounds = parent.bounds;
        CGFloat y = parent.isFlipped ? NSMinY(bounds) : NSMaxY(bounds) - height;
        NSRect rect = NSMakeRect(NSMinX(bounds), y, NSWidth(bounds), height);
        NSView<GravecordGlass> *glass = [[glassClass alloc] initWithFrame:rect];
        if (!glass) return false;
        glass.cornerRadius = 0;
        glass.contentView = [[NSView alloc] initWithFrame:glass.bounds];
        glass.autoresizingMask = NSViewWidthSizable |
            (parent.isFlipped ? NSViewMaxYMargin : NSViewMinYMargin);
        [parent addSubview:glass positioned:NSWindowBelow relativeTo:renderer];
        return true;
    }
    return false;
}

#import <QuartzCore/QuartzCore.h>

// Let GPUI retain all pointer, keyboard and accessibility handling.
@interface GCControlMaterial : NSView
@property(nonatomic, strong) NSView<GravecordGlass> *glass;
@end
@implementation GCControlMaterial
- (NSView *)hitTest:(NSPoint)point { return nil; }
@end

bool gc_supports_glass(void) {
    if (@available(macOS 26.0, *)) return NSClassFromString(@"NSGlassEffectView") != nil;
    return false;
}

void gc_remove_material(void *handle) {
    GCControlMaterial *host = (__bridge_transfer GCControlMaterial *)handle;
    [host removeFromSuperview];
}

void *gc_update_material(void *rawView, void *handle, double x, double y,
                         double width, double height, double radius) {
    NSView *renderer = (__bridge NSView *)rawView;
    GCControlMaterial *host = (__bridge GCControlMaterial *)handle;
    if (!renderer.superview || !gc_supports_glass() || width < 10 || height < 10 ||
        NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency) {
        gc_remove_material(handle);
        return NULL;
    }
    NSRect rect = NSMakeRect(x, renderer.isFlipped ? y : NSHeight(renderer.bounds)-y-height,
                             width, height);
    rect = [renderer convertRect:rect toView:renderer.superview];
    if (!host) {
        host = [[GCControlMaterial alloc] initWithFrame:rect];
        host.wantsLayer = YES;
        host.accessibilityHidden = YES;
        host.glass = [[NSClassFromString(@"NSGlassEffectView") alloc] initWithFrame:host.bounds];
        host.glass.cornerRadius = radius;
        host.glass.contentView = [[NSView alloc] initWithFrame:host.bounds];
        [host addSubview:host.glass];
        [renderer.superview addSubview:host positioned:NSWindowAbove relativeTo:renderer];
    }
    if (!handle || !NSEqualRects(host.frame, rect)) {
        host.frame = rect;
        host.glass.frame = host.bounds;
        // Keep native refraction away from text and icons painted in the Metal layer.
        CAShapeLayer *mask = [CAShapeLayer layer];
        mask.fillRule = kCAFillRuleEvenOdd;
        CGMutablePathRef path = CGPathCreateMutable();
        CGPathAddRect(path, NULL, host.bounds);
        CGPathAddRoundedRect(path, NULL, CGRectInset(host.bounds, 4, 4), radius-4, radius-4);
        mask.path = path;
        CGPathRelease(path);
        host.layer.mask = mask;
    }
    return handle ?: (__bridge_retained void *)host;
}
