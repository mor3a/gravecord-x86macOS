// The right-click menus as AppKit menus. `native_menu.rs` describes one as JSON and gets back what was picked.
#import <AppKit/AppKit.h>

enum { GCMenuSlide = 0, GCMenuDone = 1 };
typedef void (*GCMenuCallback)(void *context, int kind, int64_t item, double value);

static NSMenu *shownMenu;

@interface GravecordMenu : NSObject
@property(nonatomic) void *context;
@property(nonatomic) GCMenuCallback callback;
@property(nonatomic) int64_t picked;
@property(nonatomic) BOOL shift;
@end

static NSString *text(NSDictionary *from, NSString *key) {
    id value = from[key];
    return [value isKindOfClass:NSString.class] ? value : nil;
}

static NSImage *dotImage(uint32_t rgb) {
    NSColor *fill = [NSColor colorWithSRGBRed:((rgb >> 16) & 255) / 255.0
                                        green:((rgb >> 8) & 255) / 255.0
                                         blue:(rgb & 255) / 255.0 alpha:1];
    return [NSImage imageWithSize:NSMakeSize(16, 16) flipped:NO drawingHandler:^BOOL(NSRect rect) {
        [fill setFill];
        [[NSBezierPath bezierPathWithOvalInRect:NSInsetRect(rect, 2, 2)] fill];
        return YES;
    }];
}

// A picture file (PNG, WebP), `side` points large.
static NSImage *fileImage(NSDictionary *from, CGFloat side) {
    NSString *encoded = text(from, @"file");
    NSData *data = encoded ? [[NSData alloc] initWithBase64EncodedString:encoded options:0] : nil;
    NSImage *image = data ? [[NSImage alloc] initWithData:data] : nil;
    CGFloat longest = MAX(image.size.width, image.size.height);
    if (longest <= 0) return nil;
    image.size = NSMakeSize(image.size.width * side / longest, image.size.height * side / longest);
    return image;
}

static NSImage *itemImage(NSDictionary *from) {
    if (from[@"dot"]) return dotImage([from[@"dot"] unsignedIntValue]);
    if (from[@"file"]) return fileImage(from, 16);
    NSString *svg = text(from, @"svg");
    if (!svg) return nil;
    NSImage *image = [[NSImage alloc] initWithData:[svg dataUsingEncoding:NSUTF8StringEncoding]];
    image.size = NSMakeSize(16, 16);
    image.template = YES;
    return image;
}

static NSImage *tinted(NSImage *image, NSColor *color) {
    return [NSImage imageWithSize:image.size flipped:NO drawingHandler:^BOOL(NSRect rect) {
        [image drawInRect:rect];
        [color set];
        NSRectFillUsingOperation(rect, NSCompositingOperationSourceAtop);
        return YES;
    }];
}

@implementation GravecordMenu

- (void)pick:(NSMenuItem *)item {
    self.picked = item.tag;
    self.shift = (NSEvent.modifierFlags & NSEventModifierFlagShift) != 0;
}

- (void)pickButton:(NSButton *)button {
    self.picked = button.tag;
    self.shift = (NSEvent.modifierFlags & NSEventModifierFlagShift) != 0;
    [button.enclosingMenuItem.menu cancelTracking];
}

- (void)slide:(NSSlider *)slider {
    self.callback(self.context, GCMenuSlide, slider.tag, slider.doubleValue);
    NSTextField *value = [slider.superview viewWithTag:-2];
    value.stringValue = [NSString stringWithFormat:@"%.0f%%", slider.doubleValue];
}

- (NSView *)sliderRow:(NSDictionary *)from {
    NSView *row = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 220, 46)];
    row.autoresizingMask = NSViewWidthSizable;
    NSTextField *title = [NSTextField labelWithString:text(from, @"title") ?: @""];
    title.font = [NSFont menuFontOfSize:0];
    title.frame = NSMakeRect(14, 25, 140, 17);
    NSTextField *value = [NSTextField labelWithString:
        [NSString stringWithFormat:@"%.0f%%", [from[@"value"] doubleValue]]];
    value.font = [NSFont monospacedDigitSystemFontOfSize:NSFont.smallSystemFontSize weight:NSFontWeightRegular];
    value.textColor = NSColor.secondaryLabelColor;
    value.alignment = NSTextAlignmentRight;
    value.frame = NSMakeRect(156, 25, 50, 16);
    value.autoresizingMask = NSViewMinXMargin;
    value.tag = -2;
    NSSlider *slider = [NSSlider sliderWithValue:[from[@"value"] doubleValue] minValue:0
        maxValue:[from[@"max"] doubleValue] target:self action:@selector(slide:)];
    slider.continuous = YES;
    slider.tag = [from[@"slider"] integerValue];
    slider.frame = NSMakeRect(12, 4, 196, 20);
    slider.autoresizingMask = NSViewWidthSizable;
    slider.accessibilityLabel = title.stringValue;
    row.subviews = @[title, value, slider];
    return row;
}

- (NSView *)buttonRow:(NSArray *)buttons {
    const CGFloat side = 34, gap = 6, margin = 12;
    NSView *row = [[NSView alloc] initWithFrame:
        NSMakeRect(0, 0, 2 * margin + buttons.count * (side + gap) - gap, side + 8)];
    [buttons enumerateObjectsUsingBlock:^(NSDictionary *from, NSUInteger index, BOOL *stop) {
        NSButton *button = [NSButton buttonWithTitle:text(from, @"title") ?: @"" target:self
                                              action:@selector(pickButton:)];
        NSImage *image = fileImage(from, 20);
        if (image) {
            button.image = image;
            button.imagePosition = NSImageOnly;
        }
        button.font = [NSFont systemFontOfSize:18];
        button.bordered = NO;
        button.tag = [from[@"id"] integerValue];
        button.toolTip = text(from, @"label");
        button.accessibilityLabel = text(from, @"label");
        button.wantsLayer = YES;
        button.layer.cornerRadius = side / 2;
        button.layer.backgroundColor = [NSColor.labelColor colorWithAlphaComponent:0.08].CGColor;
        button.frame = NSMakeRect(margin + index * (side + gap), 4, side, side);
        [row addSubview:button];
    }];
    return row;
}

- (NSMenu *)menuOf:(NSArray *)items {
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@""];
    menu.autoenablesItems = NO;
    for (NSDictionary *from in items) {
        if (from[@"separator"]) {
            [menu addItem:NSMenuItem.separatorItem];
            continue;
        }
        NSString *title = text(from, @"title") ?: @"";
        NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title action:nil keyEquivalent:@""];
        [menu addItem:item];
        if (from[@"heading"]) {
            item.enabled = NO;
            continue;
        }
        if (from[@"slider"]) {
            item.view = [self sliderRow:from];
            continue;
        }
        if (from[@"buttons"]) {
            item.view = [self buttonRow:from[@"buttons"]];
            continue;
        }
        BOOL disabled = [from[@"disabled"] boolValue];
        item.enabled = !disabled;
        item.image = itemImage(from);
        item.state = [from[@"on"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        NSString *key = text(from, @"key");
        if (key) {
            item.keyEquivalent = key;
            item.keyEquivalentModifierMask = NSEventModifierFlagCommand;
        }
        if ([from[@"danger"] boolValue] && !disabled) {
            item.attributedTitle = [[NSAttributedString alloc] initWithString:title attributes:@{
                NSForegroundColorAttributeName: NSColor.systemRedColor,
                NSFontAttributeName: [NSFont menuFontOfSize:0],
            }];
            if (item.image.template) item.image = tinted(item.image, NSColor.systemRedColor);
        }
        NSString *subtitle = text(from, @"subtitle");
        if (subtitle) {
            if (@available(macOS 14.4, *)) item.subtitle = subtitle;
            else item.toolTip = subtitle;
        }
        NSArray *children = from[@"children"];
        if (children) {
            item.submenu = [self menuOf:children];
        } else {
            item.tag = [from[@"id"] integerValue];
            item.target = self;
            item.action = @selector(pick:);
        }
    }
    return menu;
}

@end

// Shows the menu once the current event is over: tracking inside a block of the main queue would hold back every other
// block, and with them GPUI's tasks. `callback` gets GCMenuDone last, on the main thread, also when nothing was shown.
void gc_menu_show(void *rawView, const char *json, double x, double y, bool light, GCMenuCallback callback, void *context) {
    NSView *view = (__bridge NSView *)rawView;
    NSData *data = [NSData dataWithBytes:json length:strlen(json)];
    CFRunLoopRef loop = CFRunLoopGetMain();
    CFRunLoopPerformBlock(loop, kCFRunLoopDefaultMode, ^{
        GravecordMenu *owner = [GravecordMenu new];
        owner.context = context;
        owner.callback = callback;
        owner.picked = -1;
        NSArray *items = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
        if (view.window && [items isKindOfClass:NSArray.class]) {
            NSMenu *menu = [owner menuOf:items];
            menu.appearance = [NSAppearance appearanceNamed:light ? NSAppearanceNameAqua : NSAppearanceNameDarkAqua];
            shownMenu = menu;
            NSPoint at = NSMakePoint(x, view.isFlipped ? y : NSHeight(view.bounds) - y);
            [menu popUpMenuPositioningItem:nil atLocation:at inView:view];
            shownMenu = nil;
        }
        callback(context, GCMenuDone, owner.picked, owner.shift ? 1 : 0);
    });
    CFRunLoopWakeUp(loop);
}

void gc_menu_cancel(void) {
    [shownMenu cancelTracking];
}
