// Test the production crop and in-memory encoder without opening a display.
#import "../src/macos/SCRecorder.m"

void rust_log_info(const char *s) {}
void rust_log_debug(const char *s) {}
void rust_log_warn(const char *s) {}
void rust_log_error(const char *s) {}

// Use real stream configurations with a synthetic completion. No display, stream,
// audio device or asset writer is opened.
@interface PanStream : NSObject
@property NSUInteger updates;
@property BOOL reject;
@property BOOL stall;
@property (copy) void (^lateReply)(NSError *);
@end

@implementation PanStream
- (void)updateConfiguration:(SCStreamConfiguration *)config completionHandler:(void (^)(NSError *))reply {
    self.updates++;
    if (self.stall) {
        self.lateReply = reply;
        return;
    }
    NSError *error = self.reject ? [NSError errorWithDomain:@"test" code:1 userInfo:nil] : nil;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{ reply(error); });
}
@end

static void checkPan(void) {
    SCRecorderImpl *rec = [SCRecorderImpl new];
    PanStream *stream = [PanStream new];
    rec.stream = (SCStream *)(id)stream;
    rec.width = 720;
    rec.height = 1280;
    rec.fps = 30;
    rec.firstFrameTime = CMTimeMake(321, 600);
    rec.audioSource = sc_system_audio_available() ? SCAudioSystem : SCAudioMicrophone;
    rec.displaySize = CGSizeMake(1200, 800);
    rec.streamConfig = [rec configurationForSource:CGRectMake(11, 22, 360, 640) cursor:YES];
    SCStreamConfiguration *initial = rec.streamConfig;
    SCCaptureRegion edge = {840, 160, 360, 640};
    SCCaptureRegion overflow = {841, 160, 360, 640};
    SCCaptureRegion resized = {0, 0, 350, 640};
    assert([rec panTo:edge displayID:9 bounds:rec.displaySize] != 0); // idle
    rec.isRecording = YES;
    assert([rec panTo:edge displayID:9 bounds:rec.displaySize] != 0); // full screen
    rec.regionDisplayID = 9;
    assert([rec panTo:edge displayID:8 bounds:rec.displaySize] != 0);
    assert([rec panTo:edge displayID:9 bounds:CGSizeMake(1440, 900)] != 0);
    assert([rec panTo:overflow displayID:9 bounds:rec.displaySize] != 0);
    assert([rec panTo:resized displayID:9 bounds:rec.displaySize] != 0);
    assert(stream.updates == 0);
    stream.reject = YES;
    assert([rec panTo:edge displayID:9 bounds:rec.displaySize] != 0);
    assert(rec.streamConfig == initial && stream.updates == 1);
    stream.reject = NO;
    assert([rec panTo:edge displayID:9 bounds:rec.displaySize] == 0);
    assert([rec panTo:edge displayID:9 bounds:rec.displaySize] == 0);
    SCStreamConfiguration *moved = rec.streamConfig;
    assert(stream.updates == 2 && moved != initial);
    assert(CGRectEqualToRect(initial.sourceRect, CGRectMake(11, 22, 360, 640)));
    assert(CGRectEqualToRect(moved.sourceRect, CGRectMake(840, 160, 360, 640)));
    assert(moved.width == 720 && moved.height == 1280 && moved.showsCursor);
    assert(CMTimeCompare(moved.minimumFrameInterval, CMTimeMake(1, 30)) == 0);
    assert(CMTimeCompare(rec.firstFrameTime, CMTimeMake(321, 600)) == 0);
    if (@available(macOS 13.0, *)) {
        assert(moved.capturesAudio && moved.excludesCurrentProcessAudio);
        assert(moved.sampleRate == 48000 && moved.channelCount == 2);
    }
    stream.stall = YES;
    SCCaptureRegion topLeft = {0, 0, 360, 640};
    assert([rec panTo:topLeft displayID:9 bounds:rec.displaySize] != 0);
    assert(rec.panTimedOut && stream.lateReply);
    stream.lateReply(nil);
    assert([rec panTo:topLeft displayID:9 bounds:rec.displaySize] != 0);
    assert(stream.updates == 3 && rec.streamConfig == moved);
    puts("Passed pan bounds, settings, rejection, retry, duplicate and late completion checks.");
}

int main(void) {
    @autoreleasepool {
        checkPan();
        if (@available(macOS 14.0, *)) {
            SCStreamConfiguration *config = previewConfiguration((SCCaptureRegion){309, 72, 360, 640});
            assert(CGRectEqualToRect(config.sourceRect, CGRectMake(309, 72, 360, 640)));
            assert(config.width == 270 && config.height == 480 && config.scalesToFit);
            assert(config.showsCursor && !config.capturesAudio);
            assert(validSource(config.sourceRect, CGSizeMake(669, 712)));
            assert(!validSource(config.sourceRect, CGSizeMake(668, 712)));
            assert(!validSource(config.sourceRect, CGSizeMake(669, 711)));
            assert(!previewConfiguration((SCCaptureRegion){0, 0, 0, 0}));

            CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            CGContextRef ctx = CGBitmapContextCreate(NULL, 270, 480, 8, 0, space, (CGBitmapInfo)kCGImageAlphaPremultipliedLast);
            CGColorSpaceRelease(space);
            assert(ctx);
            CGContextSetRGBFillColor(ctx, 1, 0, 0, 1);
            CGContextFillRect(ctx, CGRectMake(0, 0, 270, 480));
            CGImageRef image = CGBitmapContextCreateImage(ctx);
            CGContextRelease(ctx);
            NSData *jpeg = previewJPEG(image, config);
            assert(jpeg.length > 2 && jpeg.length < 256 * 1024);
            assert(memcmp(jpeg.bytes, "\xff\xd8", 2) == 0);
            NSBitmapImageRep *decoded = [NSBitmapImageRep imageRepWithData:jpeg];
            assert(decoded.pixelsWide == 270 && decoded.pixelsHigh == 480);
            NSColor *pixel = [[decoded colorAtX:135 y:240] colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
            assert(pixel.redComponent > MAX(pixel.greenComponent, pixel.blueComponent) + 0.7);
            config.width = 128; // Reject a result at an unexpected resolution.
            assert(!previewJPEG(image, config));
            CGImageRelease(image);
            puts("Passed display-local crop, bounds checks and 270x480 JPEG round trip.");
        } else {
            puts("Skipped preview test (requires macOS 14 or later).");
        }
    }
}
