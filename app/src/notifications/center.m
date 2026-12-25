// Native notification center bridge. All user text stays in NSString values.
#import <Foundation/Foundation.h>
#import <UserNotifications/UserNotifications.h>

@interface GravecordNotifications : NSObject <UNUserNotificationCenterDelegate>
@property(nonatomic, assign) void (*openChannel)(uint64_t);
@property(nonatomic, assign) void (*report)(const char *);
- (void)failed:(NSString *)what error:(NSError *)error;
@end

@implementation GravecordNotifications
// Names the step and the system's reason, never what a notification says.
- (void)failed:(NSString *)what error:(NSError *)error {
    NSString *line = error ? [NSString stringWithFormat:@"%@: %@ %ld", what, error.domain, (long)error.code] : what;
    self.report(line.UTF8String);
}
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
static const UNAuthorizationOptions kOptions = UNAuthorizationOptionAlert | UNAuthorizationOptionBadge;

void gc_notifications_start(void (*openChannel)(uint64_t), void (*report)(const char *)) {
    @autoreleasepool {
        if (!NSBundle.mainBundle.bundleIdentifier) return;
        dispatch_async(dispatch_get_main_queue(), ^{
            delegate = [GravecordNotifications new];
            delegate.openChannel = openChannel;
            delegate.report = report;
            UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
            center.delegate = delegate;
            // Ask now, while the user is looking at the app: asked with the first message, the question itself comes
            // as a banner that is easily missed, and that message is lost. The system asks only once.
            [center requestAuthorizationWithOptions:kOptions completionHandler:^(BOOL allowed, NSError *error) {
                if (!allowed) [delegate failed:@"notifications are not allowed" error:error];
            }];
        });
    }
}

// The center moves an attached file away, so it gets a copy; the avatar file serves later notifications.
static UNNotificationAttachment *gc_picture(NSString *path, NSString *name) {
    if (!path) return nil;
    NSURL *copy = [[NSURL fileURLWithPath:NSTemporaryDirectory()]
        URLByAppendingPathComponent:[NSString stringWithFormat:@"gravecord-%@.png", name]];
    NSFileManager *files = NSFileManager.defaultManager;
    [files removeItemAtURL:copy error:nil];
    if (![files copyItemAtURL:[NSURL fileURLWithPath:path] toURL:copy error:nil]) return nil;
    UNNotificationAttachment *picture =
        [UNNotificationAttachment attachmentWithIdentifier:@"avatar" URL:copy options:nil error:nil];
    if (!picture) [files removeItemAtURL:copy error:nil];
    return picture;
}

void gc_notifications_show(uint64_t channel, uint64_t message, const char *title, const char *body,
                           const char *icon) {
    @autoreleasepool {
        NSString *heading = [NSString stringWithUTF8String:title];
        NSString *text = [NSString stringWithUTF8String:body];
        NSString *picture = icon ? [NSFileManager.defaultManager stringWithFileSystemRepresentation:icon length:strlen(icon)] : nil;
        dispatch_async(dispatch_get_main_queue(), ^{
            if (!delegate) return;
            UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
            [center requestAuthorizationWithOptions:kOptions completionHandler:^(BOOL allowed, NSError *error) {
                if (!allowed) {
                    [delegate failed:@"a notification was not allowed" error:error];
                    return;
                }
                UNMutableNotificationContent *content = [UNMutableNotificationContent new];
                content.title = heading;
                content.body = text;
                content.threadIdentifier = @(channel).stringValue;
                content.userInfo = @{@"channel": @(channel)};
                NSString *identifier = [NSString stringWithFormat:@"%@-%@", @(channel), @(message)];
                UNNotificationAttachment *avatar = gc_picture(picture, identifier);
                if (avatar) content.attachments = @[avatar];
                [center addNotificationRequest:[UNNotificationRequest requestWithIdentifier:identifier
                                                content:content trigger:nil]
                         withCompletionHandler:^(NSError *failure) {
                    if (failure) [delegate failed:@"a notification was not delivered" error:failure];
                }];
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

void gc_notifications_clear_all(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (delegate) [UNUserNotificationCenter.currentNotificationCenter removeAllDeliveredNotifications];
    });
}
