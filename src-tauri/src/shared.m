#import <AppKit/AppKit.h>
#include <dlfcn.h>

// Only load our own signed SwiftUI library, and only on systems supporting its UI.
// Recording on macOS 12.3 and 13 does not depend on SwiftUI 14.
typedef void (*DeviceCommand)(const char *);
static int32_t (*show_library)(const char *);
static void (*stop_library)(void);
static void (*start_library)(DeviceCommand);
static int32_t (*show_devices)(void);
static void (*reply_device)(const char *);

static NSURL *library_url(void) {
    return [NSBundle.mainBundle.privateFrameworksURL URLByAppendingPathComponent:@"PulseShared.dylib"];
}

bool pulse_shared_available(void) {
    if (@available(macOS 14, *)) {
        return [library_url() checkResourceIsReachableAndReturnError:nil];
    }
    return false;
}

void pulse_start_shared(DeviceCommand receive) {
    if (![NSThread isMainThread] || !pulse_shared_available()) return;
    // SwiftUI types outlive individual windows. Keep the module resident until app exit.
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        void *module = dlopen(library_url().fileSystemRepresentation, RTLD_NOW | RTLD_LOCAL);
        if (module) {
            show_library = dlsym(module, "pulse_shared_open_v1");
            stop_library = dlsym(module, "pulse_shared_stop_v1");
            start_library = dlsym(module, "pulse_shared_start_v1");
            show_devices = dlsym(module, "pulse_shared_devices_v1");
            reply_device = dlsym(module, "pulse_shared_reply_v1");
            if (start_library && stop_library && show_devices && reply_device) start_library(receive);
        }
    });
}

int32_t pulse_show_shared(const char *clip, bool devices) {
    if (![NSThread isMainThread] || !stop_library) return -1;
    if (devices) return start_library && show_devices && reply_device ? show_devices() : -1;
    return show_library ? show_library(clip) : -1;
}

void pulse_reply_device(const char *reply) {
    if ([NSThread isMainThread] && reply_device) reply_device(reply);
}

void pulse_stop_shared(void) {
    if (stop_library) stop_library();
}
