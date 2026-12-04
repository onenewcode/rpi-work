// Run on macOS with an AppKit session. This exercises the production WebKit bridge.
#import "panel_mac.m"

static int calls;
static BOOL expectTimeout;
static NSTimeInterval started;

static void onCall(const void *context, const uint8_t *bytes, size_t length) {
    if (!bytes) {
        if (expectTimeout && NSProcessInfo.processInfo.systemUptime - started >= 7.5) {
            WorkInspectorPanel *panel = (__bridge WorkInspectorPanel *)context;
            dispatch_async(dispatch_get_main_queue(), ^{
                if (panel.page || panel.callback) exit(5);
                work_panel_destroy((void *)context);
                if (panel.superview) exit(5);
                NSLog(@"Inspector handshake timed out and revoked its WebView");
                exit(0);
            });
            return;
        }
        NSLog(@"The inspector failed to load");
        exit(1);
    }
    if (expectTimeout) exit(2);
    NSString *request = [[NSString alloc] initWithBytes:bytes length:length encoding:NSUTF8StringEncoding];
    if (++calls == 1 && [request isEqualToString:@"{\"id\":\"1\",\"action\":\"ping\",\"arguments\":{}}"]) {
        const char *dark = "{\"id\":\"codex\",\"mode\":\"dark\",\"values\":{\"--bg\":\"#171717ff\"}}";
        work_panel_theme((void *)context, (const uint8_t *)dark, strlen(dark));
        const char *state = "{\"type\":\"hostState\",\"field\":\"session\",\"value\":{\"id\":\"fixture\"}}";
        work_panel_event((void *)context, (const uint8_t *)state, strlen(state));
        const char *response = "{\"id\":\"1\",\"value\":{\"ok\":true}}";
        work_panel_reply((void *)context, (const uint8_t *)response, strlen(response));
        return;
    }
    if (calls == 2 && [request isEqualToString:@"{\"id\":\"2\",\"action\":\"confirmed\",\"arguments\":{}}"]) {
        NSView *panel = (__bridge NSView *)context;
        if (!panel.superview) exit(5);
        work_panel_destroy((void *)context);
        if (panel.superview) exit(5);
        NSLog(@"Inspector sandbox, theme updates, host events, request, reply and teardown passed");
        exit(0);
    }
    NSLog(@"Unexpected inspector request %@", request);
    exit(2);
}

int main(int argc, const char *argv[]) {
    expectTimeout = argc == 3 && strcmp(argv[2], "--no-handshake") == 0;
    if (argc != 2 && !expectTimeout) return 3;
    @autoreleasepool {
        NSApplication *app = NSApplication.sharedApplication;
        [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(100, 100, 640, 480)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        window.title = @"Inspector bridge regression";
        NSData *bridge = [NSData dataWithContentsOfFile:@(argv[1])];
        NSString *html = @"<p>Inspector bridge test</p><script>"
            "let isolated = false;"
            "try { void parent.document; } catch { isolated = true; }"
            "addEventListener('message', e => {"
            "  if (e.source !== parent || e.data.type !== 'rpi-component-init') return;"
            "  const port = e.ports[0];"
            "  let light = false, dark = false, state = false, replied = false;"
            "  port.onmessage = ({ data }) => {"
            "    if (data.type === 'theme' && data.id === 'codex') {"
            "      if (!light && data.mode === 'light' && data.values['--bg'] === '#ffffffff') {"
            "        light = true;"
            "        port.postMessage({ type: 'call', id: 'start', action: 'ping', arguments: {} });"
            "      }"
            "      if (data.mode === 'dark' && data.values['--bg'] === '#171717ff') dark = true;"
            "    }"
            "    if (data.type === 'hostState' && data.field === 'session' && data.value.id === 'fixture') state = true;"
            "    if (data.value?.ok) replied = true;"
            "    if (light && dark && state && replied && isolated && typeof RTCPeerConnection === 'undefined') {"
            "      port.postMessage({ type: 'call', id: 'confirm', action: 'confirmed', arguments: {} });"
            "    }"
            "  };"
            "  port.postMessage({ type: 'call', id: 'bad id', action: 'ignored', arguments: {} });"
            "  port.postMessage({ type: 'call', id: 'large', action: 'ignored', arguments: '草'.repeat(6000) });"
            "});"
            "parent.postMessage({ type: 'rpi-component-ready', protocol: 1 }, '*');</script>";
        if (expectTimeout) html = @"<p>Component without a handshake</p>";
        NSData *document = [html dataUsingEncoding:NSUTF8StringEncoding];
        void *host = (__bridge void *)window.contentView;
        started = NSProcessInfo.processInfo.systemUptime;
        void *panel = work_panel_create(host, document.bytes, document.length, bridge.bytes, bridge.length, NULL, onCall);
        if (!panel) return 3;
        ((__bridge WorkInspectorPanel *)panel).context = panel;
        const char *light = "{\"id\":\"codex\",\"mode\":\"light\",\"values\":{\"--bg\":\"#ffffffff\"}}";
        work_panel_theme(panel, (const uint8_t *)light, strlen(light));
        work_panel_mount(panel, host, 0, 0, 640, 480);
        [window orderFront:nil];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
            NSLog(@"Inspector handshake or round trip timed out");
            exit(4);
        });
        [app run];
    }
}
