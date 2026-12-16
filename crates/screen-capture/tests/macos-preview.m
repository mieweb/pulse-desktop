// Test the production crop and in-memory encoder without opening a display.
#import "../src/macos/SCRecorder.m"

void rust_log_info(const char *s) {}
void rust_log_debug(const char *s) {}
void rust_log_warn(const char *s) {}
void rust_log_error(const char *s) {}

int main(void) {
    @autoreleasepool {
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
