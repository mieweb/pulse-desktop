// Opt-in native test. The stream can only see the color pattern this process draws.
#import <AppKit/AppKit.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <objc/runtime.h>
#import "SCRecorder.h"

static SCWindow *patternWindow;
static BOOL patternFilterInstalled;

static id onlyPattern(id self, SEL selector, SCDisplay *display, NSArray *applications, NSArray *windows) {
    if (!patternWindow || display.displayID != CGMainDisplayID()) abort();
    patternFilterInstalled = YES;
    return [self initWithDisplay:display includingWindows:@[patternWindow]];
}

void rust_log_info(const char *s) { fprintf(stderr, "%s\n", s); }
void rust_log_debug(const char *s) {}
void rust_log_warn(const char *s) { fprintf(stderr, "%s\n", s); }
void rust_log_error(const char *s) { fprintf(stderr, "%s\n", s); }

@interface PatternView : NSView
@end
@implementation PatternView
- (void)drawRect:(NSRect)rect {
    [NSColor.blueColor setFill]; NSRectFill(self.bounds);
    [NSColor.redColor setFill]; NSRectFill(NSMakeRect(60, 120, 90, 80));
    [NSColor.greenColor setFill]; NSRectFill(NSMakeRect(60, 40, 90, 80));
}
@end

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 2 || !CGPreflightScreenCaptureAccess()) {
            fprintf(stderr, "Run from a terminal with Screen Recording access and pass a fresh output path.\n");
            return 1;
        }
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        NSScreen *screen = nil;
        for (NSScreen *candidate in NSScreen.screens) {
            if ([candidate.deviceDescription[@"NSScreenNumber"] unsignedIntValue] == CGMainDisplayID()) screen = candidate;
        }
        if (!screen) return 1;
        NSRect frame = NSMakeRect(NSMinX(screen.frame) + 200, NSMaxY(screen.frame) - 480, 260, 300);
        NSWindow *window = [[NSWindow alloc] initWithContentRect:frame styleMask:NSWindowStyleMaskBorderless
                                                        backing:NSBackingStoreBuffered defer:NO];
        window.contentView = [PatternView new];
        window.hasShadow = NO;
        [window orderFrontRegardless];
        [window display];
        CGWindowID patternID = (CGWindowID)window.windowNumber;
        // All capture in this harness must use the synthetic window as its sole source.
        method_setImplementation(class_getInstanceMethod(SCContentFilter.class,
            @selector(initWithDisplay:excludingApplications:exceptingWindows:)), (IMP)onlyPattern);

        [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *error) {
            for (SCWindow *w in content.windows) if (w.windowID == patternID) patternWindow = w;
            if (!patternWindow) { fprintf(stderr, "Synthetic window unavailable\n"); exit(1); }
            // Recorder setup waits on ScreenCaptureKit callbacks, so leave this callback queue first.
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
                SCCaptureRegion region = {260, 280, 90, 160};
                char message[1024] = {};
                SCRecorder *rec = sc_recorder_create(argv[1], &region, 30, 80, CGMainDisplayID(),
                                                      false, NULL, false, message, sizeof(message));
                if (!rec) { fprintf(stderr, "%s\n", message); exit(1); }
                if (!patternFilterInstalled) abort();
                if (sc_recorder_start(rec)) { fprintf(stderr, "%s\n", sc_recorder_last_error(rec)); exit(1); }
                [NSThread sleepForTimeInterval:1.2];
                if (sc_recorder_stop(rec)) { fprintf(stderr, "%s\n", sc_recorder_last_error(rec)); exit(1); }
                printf("%.3f\n", sc_recorder_duration(rec));
                sc_recorder_free(rec);
                exit(0);
            });
        }];
        [NSApp run];
    }
}
