// Native notification center bridge. All user text stays in NSString values.
#import <Foundation/Foundation.h>
#import <UserNotifications/UserNotifications.h>

@interface GravecordNotifications : NSObject <UNUserNotificationCenterDelegate>
@property(nonatomic, assign) void (*openChannel)(uint64_t);
@end

@implementation GravecordNotifications
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notice
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))done {
    done(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList);
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
 didReceiveNotificationResponse:(UNNotificationResponse *)response
          withCompletionHandler:(void (^)(void))done {
    if ([response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier]) {
        NSNumber *channel = response.notification.request.content.userInfo[@"channel"];
        if ([channel isKindOfClass:NSNumber.class] && channel.unsignedLongLongValue)
            self.openChannel(channel.unsignedLongLongValue);
    }
    done();
}
@end

// The center holds its delegate weakly. Keep the delegate for the process lifetime.
static GravecordNotifications *delegate;
void gc_notifications_start(void (*openChannel)(uint64_t)) {
    @autoreleasepool {
        if (!NSBundle.mainBundle.bundleIdentifier) return;
        dispatch_async(dispatch_get_main_queue(), ^{
            delegate = [GravecordNotifications new];
            delegate.openChannel = openChannel;
            UNUserNotificationCenter.currentNotificationCenter.delegate = delegate;
        });
    }
}

void gc_notifications_show(uint64_t channel, uint64_t message, const char *title, const char *body) {
    @autoreleasepool {
        NSString *heading = [NSString stringWithUTF8String:title];
        NSString *text = [NSString stringWithUTF8String:body];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (!delegate) return;
            UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
            [center requestAuthorizationWithOptions:UNAuthorizationOptionAlert
                                  completionHandler:^(BOOL allowed, NSError *error) {
                if (!allowed) return;
                UNMutableNotificationContent *content = [UNMutableNotificationContent new];
                content.title = heading;
                content.body = text;
                content.threadIdentifier = @(channel).stringValue;
                content.userInfo = @{@"channel": @(channel)};
                NSString *identifier = [NSString stringWithFormat:@"%@-%@", @(channel), @(message)];
                [center addNotificationRequest:[UNNotificationRequest requestWithIdentifier:identifier
                                                content:content trigger:nil] withCompletionHandler:nil];
            }];
        });
    }
}

void gc_notifications_clear(uint64_t channel) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!delegate) return;
        UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
        [center getDeliveredNotificationsWithCompletionHandler:^(NSArray<UNNotification *> *items) {
            NSMutableArray *ids = [NSMutableArray array];
            for (UNNotification *item in items) {
                if ([item.request.content.threadIdentifier isEqualToString:@(channel).stringValue])
                    [ids addObject:item.request.identifier];
            }
            if (ids.count) [center removeDeliveredNotificationsWithIdentifiers:ids];
        }];
    });
}
