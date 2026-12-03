#import <AppKit/AppKit.h>
#include <stdbool.h>
#include <stddef.h>

static __weak NSWindow *workbenchWindow;
static NSStatusItem *workbenchStatusItem;

double work_mac_double_click_interval(void) {
    return NSEvent.doubleClickInterval;
}

void work_mac_show_workbench(void) {
    NSWindow *window = workbenchWindow;
    if (!window) return;

    [NSApp unhideWithoutActivation];
    if (window.miniaturized) [window deminiaturize:nil];
    [NSApp activateIgnoringOtherApps:YES];
    [window makeKeyAndOrderFront:nil];
}

bool work_mac_hide_workbench(void) {
    NSWindow *window = workbenchWindow;
    if (!workbenchStatusItem.visible || !window) return false;

    [window orderOut:nil];
    return true;
}

@interface WorkStatusMenuTarget : NSObject
- (void)showWorkbench:(id)sender;
@end

@implementation WorkStatusMenuTarget
- (void)showWorkbench:(id)sender {
    work_mac_show_workbench();
}
@end

bool work_mac_install_icons(void *view, const unsigned char *bytes, size_t length) {
    NSWindow *window = ((__bridge NSView *)view).window;
    if (!window) return false;
    workbenchWindow = window;
    if (workbenchStatusItem) return true;

    NSData *data = [NSData dataWithBytes:bytes length:length];
    NSImage *dockImage = [[NSImage alloc] initWithData:data];
    if (!dockImage) return false;
    NSApp.applicationIconImage = dockImage;

    NSImage *menuImage = [dockImage copy];
    menuImage.size = NSMakeSize(18, 18);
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
    [menu addItem:NSMenuItem.separatorItem];
    NSMenuItem *quit = [menu addItemWithTitle:@"退出 WorkrPi" action:@selector(terminate:) keyEquivalent:@""];
    quit.target = NSApp;
    item.menu = menu;
    workbenchStatusItem = item;
    return true;
}
