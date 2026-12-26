// Opt-in native test. The stream can only see the color pattern this process draws.
#import <AppKit/AppKit.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <objc/runtime.h>
#import "SCRecorder.h"

static SCWindow *patternWindow;
static int patternFilters;
static void (*setCursor)(id, SEL, BOOL);

static void hideCursor(id self, SEL selector, BOOL requested) {
    setCursor(self, selector, NO);
}

static id onlyPattern(id self, SEL selector, SCDisplay *display, NSArray *applications, NSArray *windows) {
    if (!patternWindow || display.displayID != CGMainDisplayID()) abort();
    patternFilters++;
    return [self initWithDisplay:display includingWindows:@[patternWindow]];
}

// Run the production screenshot path using the same isolated window as the recorder.
static void checkPreview(SCCaptureRegion region, const char *path) {
    if (@available(macOS 14.0, *)) {
        int before = patternFilters;
        NSMutableData *jpeg = [NSMutableData dataWithLength:256 * 1024];
        size_t length = sc_preview_jpeg(CGMainDisplayID(), region, jpeg.mutableBytes, jpeg.length);
        if (length && patternFilters != before + 1) abort();
        if (!length || length >= jpeg.length) {
            // Keep checking the movie independently. An empty JPEG fails the
            // preview check after the script has inspected both ends of the take.
            fprintf(stderr, "No preview of the isolated pattern at (%u, %u)\n", region.x, region.y);
            length = 0;
        }
        jpeg.length = length;
        if (![jpeg writeToFile:[NSString stringWithUTF8String:path] atomically:YES]) exit(1);
    }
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
    // A separate crop at (+100, -50) in display points has the colors reversed.
    [NSColor.greenColor setFill]; NSRectFill(NSMakeRect(160, 170, 90, 80));
    [NSColor.redColor setFill]; NSRectFill(NSMakeRect(160, 90, 90, 80));
}
@end

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 4 || !CGPreflightScreenCaptureAccess()) {
            fprintf(stderr, "Run from a terminal with Screen Recording access and pass fresh output paths.\n");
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
        Method filter = class_getInstanceMethod(SCContentFilter.class,
            @selector(initWithDisplay:excludingApplications:exceptingWindows:));
        Method cursor = class_getInstanceMethod(SCStreamConfiguration.class, @selector(setShowsCursor:));
        if (!filter || !cursor) abort();
        method_setImplementation(filter, (IMP)onlyPattern);
        setCursor = (void (*)(id, SEL, BOOL))method_setImplementation(cursor, (IMP)hideCursor);

        [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *error) {
            for (SCWindow *w in content.windows) {
                if (w.windowID == patternID && w.owningApplication.processID == NSProcessInfo.processInfo.processIdentifier) {
                    patternWindow = w;
                }
            }
            if (!patternWindow) { fprintf(stderr, "Synthetic window unavailable\n"); exit(1); }
            // Recorder setup waits on ScreenCaptureKit callbacks, so leave this callback queue first.
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
                SCCaptureRegion region = {260, 280, 90, 160};
                checkPreview(region, argv[2]);
                int before = patternFilters;
                char message[1024] = {};
                SCRecorder *rec = sc_recorder_create(argv[1], &region, 30, 80, CGMainDisplayID(),
                                                      SCAudioOff, NULL, false, message, sizeof(message));
                if (!rec) { fprintf(stderr, "%s\n", message); exit(1); }
                if (patternFilters != before + 1) abort();
                if (sc_recorder_start(rec)) { fprintf(stderr, "%s\n", sc_recorder_last_error(rec)); exit(1); }
                [NSThread sleepForTimeInterval:0.6];
                SCCaptureRegion resized = region;
                resized.width++;
                if (!sc_recorder_pan(rec, CGMainDisplayID(), resized)) abort();
                for (int step = 0; step < 10; step++) {
                    region.x += 10;
                    region.y -= 5;
                    if (sc_recorder_pan(rec, CGMainDisplayID(), region)) {
                        fprintf(stderr, "Pan failed: %s\n", sc_recorder_last_error(rec));
                        exit(1);
                    }
                    [NSThread sleepForTimeInterval:1.0 / 30];
                }
                if (patternFilters != before + 1) abort(); // The same isolated stream stayed active.
                checkPreview(region, argv[3]);
                [NSThread sleepForTimeInterval:0.6];
                if (sc_recorder_stop(rec)) { fprintf(stderr, "%s\n", sc_recorder_last_error(rec)); exit(1); }
                printf("%.3f\n", sc_recorder_duration(rec));
                sc_recorder_free(rec);
                exit(0);
            });
        }];
        [NSApp run];
    }
}
