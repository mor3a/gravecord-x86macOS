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

// The glass of `gc_install_titlebar_glass` still costs a blur on each frame where an opaque window covers it.
void gc_show_titlebar_glass(void *rawView, bool shown) {
    Class glassClass = NSClassFromString(@"NSGlassEffectView");
    if (![NSThread isMainThread] || !rawView || !glassClass) return;
    for (NSView *view in ((__bridge NSView *)rawView).superview.subviews) {
        if ([view isKindOfClass:glassClass]) view.hidden = !shown;
    }
}

bool gc_supports_glass(void) {
    if (@available(macOS 26.0, *)) return NSClassFromString(@"NSGlassEffectView") != nil;
    return false;
}

bool gc_reduce_transparency(void) {
    return NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency;
}
