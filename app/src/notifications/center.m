// Native notification center bridge. All user text stays in NSString values.
#import <Foundation/Foundation.h>
#import <Intents/Intents.h>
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

// `content` as a message from a person, whose picture macOS shows in place of the app's icon, or nil. Without the
// entitlement com.apple.developer.usernotifications.communication, which an ad-hoc signature cannot carry, macOS may show
// the plain icon and does not say so.
static UNNotificationContent *gc_communication_content(UNMutableNotificationContent *content,
                                                       NSString *channelId,
                                                       NSString *heading,
                                                       NSString *picture) {
    if (!picture) return nil;
    NSData *data = [NSData dataWithContentsOfFile:picture];
    if (!data.length) return nil;
    INImage *avatarImage = [INImage imageWithImageData:data];
    if (!avatarImage) return nil;

    // One channel has many senders, and macOS keeps a picture for each: the file is named after the picture.
    NSString *person = picture.lastPathComponent;
    INPersonHandle *handle = [[INPersonHandle alloc] initWithValue:person type:INPersonHandleTypeUnknown];
    INPerson *sender = [[INPerson alloc] initWithPersonHandle:handle
                                               nameComponents:nil
                                                  displayName:heading
                                                        image:avatarImage
                                            contactIdentifier:nil
                                             customIdentifier:person
                                                         isMe:NO
                                               suggestionType:INPersonSuggestionTypeNone];
    // The banner's text comes from `content`. The intent is not donated: Siri need not know who writes.
    INSendMessageIntent *intent =
        [[INSendMessageIntent alloc] initWithRecipients:nil
                                    outgoingMessageType:INOutgoingMessageTypeOutgoingMessageText
                                                content:nil
                                     speakableGroupName:nil
                                 conversationIdentifier:channelId
                                            serviceName:nil
                                                 sender:sender
                                            attachments:nil];
    [intent setImage:avatarImage forParameterNamed:@"sender"];

    NSError *updateError = nil;
    UNNotificationContent *updated = [content contentByUpdatingWithProvider:intent error:&updateError];
    if (!updated || updateError) return nil;
    return updated;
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
                NSString *channelId = @(channel).stringValue;
                UNMutableNotificationContent *content = [UNMutableNotificationContent new];
                content.title = heading;
                content.body = text;
                content.threadIdentifier = channelId;
                content.userInfo = @{@"channel": @(channel)};
                NSString *identifier = [NSString stringWithFormat:@"%@-%@", channelId, @(message)];
                // Attached as well, or nothing would show the sender where macOS keeps the app's icon.
                UNNotificationAttachment *avatar = gc_picture(picture, identifier);
                if (avatar) content.attachments = @[avatar];
                UNNotificationContent *finalContent =
                    gc_communication_content(content, channelId, heading, picture) ?: content;
                [center addNotificationRequest:[UNNotificationRequest requestWithIdentifier:identifier
                                                content:finalContent trigger:nil]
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
        NSString *channelId = @(channel).stringValue;
        UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
        [center getDeliveredNotificationsWithCompletionHandler:^(NSArray<UNNotification *> *items) {
            NSMutableArray *ids = [NSMutableArray array];
            for (UNNotification *item in items) {
                if ([item.request.content.threadIdentifier isEqualToString:channelId])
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
