// Tells the app what Windows' connectivity hint and power notifications tell it there: that the network came, went or
// goes another way now (another router, a VPN, a proxy), and that the Mac woke.
#import <AppKit/AppKit.h>
#import <SystemConfiguration/SystemConfiguration.h>

enum { GCNetworkOffline = 0, GCNetworkChanged = 1, GCWoke = 2 };
typedef void (*GCNetworkCallback)(void *context, int event);

@interface GCNetworkWatch : NSObject {
@public
    dispatch_queue_t queue;
    SCDynamicStoreRef store;
    NSArray<NSString *> *keys;
    NSDictionary *last;
    id wake;
    GCNetworkCallback callback;
    void *context;
}
@end

@implementation GCNetworkWatch
- (NSDictionary *)read {
    NSDictionary *now = CFBridgingRelease(SCDynamicStoreCopyMultiple(store, (__bridge CFArrayRef)keys, NULL));
    return now ?: @{};
}

- (BOOL)online:(NSDictionary *)state {
    return state[keys[0]] != nil || state[keys[1]] != nil;
}

- (void)changed {
    NSDictionary *now = [self read];
    if (!callback || [now isEqualToDictionary:last]) return;
    BOOL was = [self online:last], is = [self online:now];
    last = now;
    if (is) callback(context, GCNetworkChanged);
    else if (was) callback(context, GCNetworkOffline);
}
@end

static void gc_store_changed(SCDynamicStoreRef store, CFArrayRef changed, void *info) {
    [(__bridge GCNetworkWatch *)info changed];
}

// The callback runs on a queue of the watch, one call at a time, and never after `gc_unwatch_network` returned.
void *gc_watch_network(GCNetworkCallback callback, void *context) {
    GCNetworkWatch *watch = [GCNetworkWatch new];
    watch->queue = dispatch_queue_create("gravecord.network", DISPATCH_QUEUE_SERIAL);
    watch->callback = callback;
    watch->context = context;
    watch->keys = @[
        @"State:/Network/Global/IPv4", @"State:/Network/Global/IPv6", @"State:/Network/Global/Proxies",
    ];
    // The watch outlives the store's queue, which `gc_unwatch_network` takes away first.
    SCDynamicStoreContext info = {0, (__bridge void *)watch, NULL, NULL, NULL};
    watch->store = SCDynamicStoreCreate(NULL, CFSTR("gravecord"), gc_store_changed, &info);
    if (!watch->store) return NULL;
    watch->last = [watch read];
    SCDynamicStoreSetNotificationKeys(watch->store, (__bridge CFArrayRef)watch->keys, NULL);
    SCDynamicStoreSetDispatchQueue(watch->store, watch->queue);
    __weak GCNetworkWatch *weak = watch;
    dispatch_queue_t queue = watch->queue;
    watch->wake = [NSWorkspace.sharedWorkspace.notificationCenter
        addObserverForName:NSWorkspaceDidWakeNotification object:nil queue:nil
        usingBlock:^(NSNotification *note) {
            dispatch_async(queue, ^{
                GCNetworkWatch *strong = weak;
                if (strong && strong->callback) strong->callback(strong->context, GCWoke);
            });
        }];
    return (void *)CFBridgingRetain(watch);
}

// Not to be called from the callback.
void gc_unwatch_network(void *raw) {
    if (!raw) return;
    GCNetworkWatch *watch = CFBridgingRelease(raw);
    [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:watch->wake];
    SCDynamicStoreSetDispatchQueue(watch->store, NULL);
    dispatch_sync(watch->queue, ^{
        watch->callback = NULL;
    });
    CFRelease(watch->store);
    watch->store = NULL;
}
