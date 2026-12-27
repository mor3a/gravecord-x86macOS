#import <AppKit/AppKit.h>
#import <stdatomic.h>

// Keep frame-time reads independent of the preferences service. The distributed
// notification can be coalesced while suspended, so refresh on activation too.
static atomic_bool light;

static void refreshTheme(void) {
    NSString *style = [NSUserDefaults.standardUserDefaults stringForKey:@"AppleInterfaceStyle"];
    atomic_store_explicit(&light, ![style isEqualToString:@"Dark"], memory_order_relaxed);
}

bool gc_device_light(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        @autoreleasepool {
            // Both centers retain their block observers for the application's lifetime.
            void (^refresh)(NSNotification *) = ^(NSNotification *note) {
                (void)note;
                refreshTheme();
            };
            [NSDistributedNotificationCenter.defaultCenter
                addObserverForName:@"AppleInterfaceThemeChangedNotification"
                object:nil queue:NSOperationQueue.mainQueue usingBlock:refresh];
            [NSNotificationCenter.defaultCenter
                addObserverForName:NSApplicationDidBecomeActiveNotification
                object:nil queue:NSOperationQueue.mainQueue usingBlock:refresh];
            refreshTheme();
        }
    });
    return atomic_load_explicit(&light, memory_order_relaxed);
}
