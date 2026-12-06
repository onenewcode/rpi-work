#import <AppKit/AppKit.h>
#include <stdbool.h>
#include <stddef.h>

static __weak NSWindow *workbenchWindow;
static NSStatusItem *workbenchStatusItem;
static NSApplicationActivationPolicy foregroundPolicy;
static bool backgroundMode;
static void (*openBackgroundMode)(void);

double work_mac_double_click_interval(void) {
    return NSEvent.doubleClickInterval;
}

static void show_window(NSWindow *window) {
    if (!window) return;
    workbenchWindow = window;

    if (backgroundMode) {
        [NSApp setActivationPolicy:foregroundPolicy];
        backgroundMode = false;
    }
    [NSApp unhideWithoutActivation];
    if (window.miniaturized) [window deminiaturize:nil];
    [NSApp activateIgnoringOtherApps:YES];
    [window makeKeyAndOrderFront:nil];
}

void work_mac_show_workbench(void) {
    show_window(workbenchWindow);
}

void work_mac_show_window(void *view) {
    show_window(((__bridge NSView *)view).window);
}

bool work_mac_enter_background(void *view) {
    NSWindow *window = ((__bridge NSView *)view).window;
    if (!workbenchStatusItem.visible || !window) return false;
    workbenchWindow = window;
    if (!backgroundMode) {
        foregroundPolicy = NSApp.activationPolicy;
        backgroundMode = true;
        [NSApp hide:nil];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    }
    return true;
}

bool work_mac_hide_window(void *view) {
    NSWindow *window = ((__bridge NSView *)view).window;
    if (!workbenchStatusItem.visible || !window) return false;
    workbenchWindow = window;
    [window orderOut:nil];
    return true;
}

@interface WorkStatusMenuTarget : NSObject
- (void)showWorkbench:(id)sender;
- (void)openBackgroundMode:(id)sender;
@end

@implementation WorkStatusMenuTarget
- (void)showWorkbench:(id)sender {
    work_mac_show_workbench();
}

- (void)openBackgroundMode:(id)sender {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (openBackgroundMode) openBackgroundMode();
    });
}
@end

static NSImage *work_mac_image_from_bytes(const unsigned char *bytes, size_t length, CGFloat points) {
    NSData *data = [NSData dataWithBytes:bytes length:length];
    NSImage *image = [[NSImage alloc] initWithData:data];
    if (!image) return nil;
    image.size = NSMakeSize(points, points);
    return image;
}

bool work_mac_install_icons(
    void *view,
    const unsigned char *dock_bytes,
    size_t dock_length,
    const unsigned char *menu_bytes,
    size_t menu_length,
    void (*open_background_mode)(void)
) {
    NSWindow *window = ((__bridge NSView *)view).window;
    if (!window) return false;
    workbenchWindow = window;
    openBackgroundMode = open_background_mode;
    if (workbenchStatusItem) return true;

    NSImage *dockImage = work_mac_image_from_bytes(dock_bytes, dock_length, 128);
    NSImage *menuImage = work_mac_image_from_bytes(menu_bytes, menu_length, 18);
    if (!dockImage || !menuImage) return false;
    NSApp.applicationIconImage = dockImage;
    menuImage.template = NO;

    NSStatusBar *bar = NSStatusBar.systemStatusBar;
    NSStatusItem *item = [bar statusItemWithLength:NSSquareStatusItemLength];
    NSStatusBarButton *button = item.button;
    if (!button) {
        if (item) [bar removeStatusItem:item];
        return false;
    }
    button.image = menuImage;
    button.toolTip = @"WorkrPi";
    [button setAccessibilityLabel:@"WorkrPi"];

    static WorkStatusMenuTarget *target;
    target = [WorkStatusMenuTarget new];
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"WorkrPi"];
    NSMenuItem *show = [menu addItemWithTitle:@"显示工作窗口" action:@selector(showWorkbench:) keyEquivalent:@""];
    show.target = target;
    NSMenuItem *background = [menu addItemWithTitle:@"进入后台模式…" action:@selector(openBackgroundMode:) keyEquivalent:@""];
    background.target = target;
    [menu addItem:NSMenuItem.separatorItem];
    NSMenuItem *quit = [menu addItemWithTitle:@"退出 WorkrPi" action:@selector(terminate:) keyEquivalent:@""];
    quit.target = NSApp;
    item.menu = menu;
    workbenchStatusItem = item;
    return true;
}
