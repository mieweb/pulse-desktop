#import <AVFoundation/AVFoundation.h>
#import <AppKit/AppKit.h>
#include <string.h>

// Called on a bounded background worker. Return a malloc-owned string or NULL for
// an unreadable, incomplete or unsupported movie.
char *pulse_copy_thumbnail(const char *path) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
        AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:@{
            AVURLAssetReferenceRestrictionsKey: @(AVAssetReferenceRestrictionForbidAll)
        }];
        AVAssetImageGenerator *generator = [AVAssetImageGenerator assetImageGeneratorWithAsset:asset];
        generator.appliesPreferredTrackTransform = YES;
        generator.maximumSize = CGSizeMake(160, 160);
        // The batch API also works on macOS 12.3. Bound the wait for broken media.
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        __block NSData *jpeg = nil;
        [generator generateCGImagesAsynchronouslyForTimes:@[[NSValue valueWithCMTime:kCMTimeZero]]
            completionHandler:^(__unused CMTime requested, CGImageRef frame, __unused CMTime actual,
                                AVAssetImageGeneratorResult result, __unused NSError *error) {
                if (result == AVAssetImageGeneratorSucceeded && frame) {
                    NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithCGImage:frame];
                    jpeg = [bitmap representationUsingType:NSBitmapImageFileTypeJPEG
                                                properties:@{ NSImageCompressionFactor: @0.8 }];
                }
                dispatch_semaphore_signal(done);
            }];
        if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC))) {
            [generator cancelAllCGImageGeneration];
            return NULL;
        }
        return jpeg.length ? strdup([jpeg base64EncodedStringWithOptions:0].UTF8String) : NULL;
    }
}
