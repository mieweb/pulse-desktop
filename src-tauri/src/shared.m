#import <AppKit/AppKit.h>
#include <dlfcn.h>

// Only load our own signed SwiftUI library, and only on systems supporting its UI.
// Loading is lazy so recording on macOS 12.3 and 13 does not depend on SwiftUI 14.
static int32_t (*show_library)(const char *);
static void (*stop_library)(void);

static NSURL *library_url(void) {
    return [NSBundle.mainBundle.privateFrameworksURL URLByAppendingPathComponent:@"PulseShared.dylib"];
}

bool pulse_shared_available(void) {
    if (@available(macOS 14, *)) {
        return [library_url() checkResourceIsReachableAndReturnError:nil];
    }
    return false;
}

int32_t pulse_show_shared(const char *clip) {
    if (![NSThread isMainThread] || !pulse_shared_available()) return -1;
    // SwiftUI types outlive individual windows. Keep the module resident until app exit.
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        void *module = dlopen(library_url().fileSystemRepresentation, RTLD_NOW | RTLD_LOCAL);
        if (module) {
            show_library = dlsym(module, "pulse_shared_open_v1");
            stop_library = dlsym(module, "pulse_shared_stop_v1");
        }
    });
    return show_library && stop_library ? show_library(clip) : -1;
}

void pulse_stop_shared(void) {
    if (stop_library) stop_library();
}
