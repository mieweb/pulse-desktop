//
//  SCRecorder.m
//  ScreenCaptureKit wrapper implementation
//
//  Captures screen using ScreenCaptureKit and writes to MP4 using AVAssetWriter
//

#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <AVFoundation/AVFoundation.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import "SCRecorder.h"

// Logging macros that use Rust's logging system
#define LOG_INFO(fmt, ...) do { \
    NSString *msg = [NSString stringWithFormat:fmt, ##__VA_ARGS__]; \
    rust_log_info([msg UTF8String]); \
} while(0)

#define LOG_DEBUG(fmt, ...) do { \
    NSString *msg = [NSString stringWithFormat:fmt, ##__VA_ARGS__]; \
    rust_log_debug([msg UTF8String]); \
} while(0)

#define LOG_WARN(fmt, ...) do { \
    NSString *msg = [NSString stringWithFormat:fmt, ##__VA_ARGS__]; \
    rust_log_warn([msg UTF8String]); \
} while(0)

#define LOG_ERROR(fmt, ...) do { \
    NSString *msg = [NSString stringWithFormat:fmt, ##__VA_ARGS__]; \
    rust_log_error([msg UTF8String]); \
} while(0)

API_AVAILABLE(macos(12.3))
@interface SCRecorderImpl : NSObject <SCStreamOutput, SCStreamDelegate, AVCaptureAudioDataOutputSampleBufferDelegate>

@property (nonatomic, strong) SCStream *stream;
@property (nonatomic, strong) SCContentFilter *filter;
@property (nonatomic, strong) SCStreamConfiguration *streamConfig;
@property (nonatomic, strong) AVAssetWriter *assetWriter;
@property (nonatomic, strong) AVAssetWriterInput *videoInput;
@property (nonatomic, strong) AVAssetWriterInput *audioInput;
@property (nonatomic, strong) AVCaptureSession *audioSession;
@property (nonatomic, strong) NSString *outputPath;
@property (nonatomic, strong) NSString *lastError;
@property (nonatomic, strong) NSString *audioDeviceID;  // User-selected audio device ID
@property (nonatomic, assign) NSTimeInterval startTime;
@property (nonatomic, assign) CMTime firstFrameTime;
@property (nonatomic, assign) CMTime firstAudioTime;
@property (nonatomic, assign) BOOL hasFirstFrame;
@property (nonatomic, assign) BOOL hasFirstAudio;
@property (nonatomic, assign) CMSampleBufferRef lastVideoFrame;
@property (nonatomic, strong) dispatch_queue_t sampleQueue;
@property (nonatomic, assign) BOOL isRecording;
@property (nonatomic, assign) BOOL captureAudio;
@property (nonatomic, assign) uint32_t fps;
@property (nonatomic, assign) uint32_t width;
@property (nonatomic, assign) uint32_t height;
@property (nonatomic, assign) NSTimeInterval finalDuration;

- (BOOL)configurePath:(const char*)path
                        region:(const SCCaptureRegion*)region
                        cursor:(BOOL)cursor
                           fps:(uint32_t)f
                       quality:(uint32_t)q
                     displayID:(uint32_t)displayID
                  captureAudio:(BOOL)captureAudio
                audioDeviceID:(const char*)audioDeviceID;
- (int32_t)start;
- (int32_t)stop;
- (double)duration;

@end

@implementation SCRecorderImpl

- (BOOL)configurePath:(const char*)path
                        region:(const SCCaptureRegion*)region
                        cursor:(BOOL)cursor
                           fps:(uint32_t)f
                       quality:(uint32_t)q
                     displayID:(uint32_t)displayID
                  captureAudio:(BOOL)captureAudio
                audioDeviceID:(const char*)audioDeviceID {
    {
        if (!CGPreflightScreenCaptureAccess()) {
            _lastError = @"Allow Pulse Desktop in System Settings > Privacy & Security > Screen & System Audio Recording, then reopen it.";
            return NO;
        }
        _outputPath = [NSString stringWithUTF8String:path];
        // The crop uses display points; the encoder needs even pixel dimensions.
        CGDirectDisplayID selectedID = displayID ?: CGMainDisplayID();
        CGRect localBounds = (CGRect){CGPointZero, CGDisplayBounds(selectedID).size};
        CGRect source = region ? CGRectMake(region->x, region->y, region->width, region->height) : localBounds;
        if (CGRectIsEmpty(source) || !CGRectContainsRect(localBounds, source)) {
            _lastError = @"The selected display or frame changed. Choose the frame again.";
            return NO;
        }
        CGDisplayModeRef mode = CGDisplayCopyDisplayMode(selectedID);
        CGFloat scale = mode && CGDisplayModeGetWidth(mode) ?
            (CGFloat)CGDisplayModeGetPixelWidth(mode) / CGDisplayModeGetWidth(mode) : 1;
        if (mode) CGDisplayModeRelease(mode);
        scale = MIN(scale, 1920.0 / MAX(source.size.width, source.size.height));
        uint32_t w = MAX(2, 2 * (uint32_t)lround(source.size.width * scale / 2));
        uint32_t h = MAX(2, 2 * (uint32_t)lround(source.size.height * scale / 2));
        _width = w;
        _height = h;
        _fps = f;
        _captureAudio = captureAudio;
        _sampleQueue = dispatch_queue_create("com.pulse.mediaSamples", DISPATCH_QUEUE_SERIAL);
        _audioDeviceID = audioDeviceID ? [NSString stringWithUTF8String:audioDeviceID] : nil;
        _isRecording = NO;
        _hasFirstFrame = NO;
        _hasFirstAudio = NO;
        _firstFrameTime = kCMTimeZero;
        _firstAudioTime = kCMTimeZero;
        _lastError = nil;
        _finalDuration = 0.0;
        
        // Initialize asset writer
        NSError *error = nil;
        NSURL *outputURL = [NSURL fileURLWithPath:_outputPath];
        _assetWriter = [[AVAssetWriter alloc] initWithURL:outputURL
                                                  fileType:AVFileTypeMPEG4
                                                     error:&error];
        if (error) {
            _lastError = [NSString stringWithFormat:@"Failed to create asset writer: %@", error.localizedDescription];
            return NO;
        }
        
        // Configure video settings for H.264
        NSDictionary *videoSettings = @{
            AVVideoCodecKey: AVVideoCodecTypeH264,
            AVVideoWidthKey: @(w),
            AVVideoHeightKey: @(h),
            AVVideoCompressionPropertiesKey: @{
                AVVideoAverageBitRateKey: @(w * h * 3 * f / 4), // Reasonable bitrate
                AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
                AVVideoMaxKeyFrameIntervalKey: @(f * 2), // Keyframe every 2 seconds
            }
        };
        
        _videoInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo
                                                         outputSettings:videoSettings];
        _videoInput.expectsMediaDataInRealTime = YES;
        
        if ([_assetWriter canAddInput:_videoInput]) {
            [_assetWriter addInput:_videoInput];
        } else {
            _lastError = @"Cannot add video input to asset writer";
            return NO;
        }
        
        // Add audio input if requested
        if (captureAudio) {
            NSDictionary *audioSettings = @{
                AVFormatIDKey: @(kAudioFormatMPEG4AAC),
                AVSampleRateKey: @(48000),
                AVNumberOfChannelsKey: @(1),  // Mono
                AVEncoderBitRateKey: @(128000)  // 128 kbps
            };
            
            _audioInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio
                                                             outputSettings:audioSettings];
            _audioInput.expectsMediaDataInRealTime = YES;
            
            if ([_assetWriter canAddInput:_audioInput]) {
                [_assetWriter addInput:_audioInput];
            } else {
                _lastError = @"Cannot add audio input to asset writer";
                return NO;
            }
        }
        
        // PRE-INITIALIZE ScreenCaptureKit (this is the slow part - 2-3 seconds)
        // By doing this in init, start() will be instant
        LOG_INFO(@"🚀 Pre-initializing ScreenCaptureKit (this takes 2-3 seconds)...");
        dispatch_semaphore_t semaphore = dispatch_semaphore_create(0);
        __block BOOL initSuccess = NO;
        
        [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *error) {
            if (error) {
                _lastError = [NSString stringWithFormat:@"Could not access the display: %@. In System Settings > Privacy & Security > Screen & System Audio Recording, allow Pulse Desktop and reopen it.", error.localizedDescription];
                dispatch_semaphore_signal(semaphore);
                return;
            }
            
            SCDisplay *display = nil;
            for (SCDisplay *candidate in content.displays) {
                if (candidate.displayID == selectedID) { display = candidate; break; }
            }
            if (!display) {
                _lastError = @"Wake or reconnect the selected display, then choose the frame again.";
                dispatch_semaphore_signal(semaphore);
                return;
            }
            
            // Create content filter for the display
            NSMutableArray *ownApps = [NSMutableArray array];
            for (SCRunningApplication *app in content.applications) {
                if (app.processID == NSProcessInfo.processInfo.processIdentifier) [ownApps addObject:app];
            }
            _filter = [[SCContentFilter alloc] initWithDisplay:display excludingApplications:ownApps exceptingWindows:@[]];
            
            // Configure stream
            _streamConfig = [[SCStreamConfiguration alloc] init];
            _streamConfig.width = _width;
            _streamConfig.height = _height;
            _streamConfig.minimumFrameInterval = CMTimeMake(1, _fps);
            _streamConfig.queueDepth = 5;
            _streamConfig.pixelFormat = kCVPixelFormatType_32BGRA;
            _streamConfig.showsCursor = cursor;
            _streamConfig.sourceRect = source;
            
            // Create stream (but don't start it yet)
            _stream = [[SCStream alloc] initWithFilter:_filter
                                         configuration:_streamConfig
                                              delegate:self];
            
            NSError *streamError = nil;
            [_stream addStreamOutput:self
                                type:SCStreamOutputTypeScreen
                  sampleHandlerQueue:_sampleQueue
                               error:&streamError];
            
            if (streamError) {
                _lastError = [NSString stringWithFormat:@"Failed to add stream output: %@", streamError.localizedDescription];
            } else {
                initSuccess = YES;
                LOG_INFO(@"✅ ScreenCaptureKit pre-initialized successfully");
            }
            dispatch_semaphore_signal(semaphore);
        }];
        
        // Wait for initialization to complete
        dispatch_semaphore_wait(semaphore, DISPATCH_TIME_FOREVER);
        
        if (!initSuccess) {
            return NO;
        }
        
    }
    return YES;
}

- (int32_t)start {
    if (_isRecording) {
        _lastError = @"Already recording";
        return -1;
    }
    
    if (!_stream) {
        _lastError = @"Stream not initialized - call init first";
        return -1;
    }
    
    __block SCRecorderImpl *weakSelf = self;
    dispatch_semaphore_t semaphore = dispatch_semaphore_create(0);
    __block int32_t result = 0;
    
    if (_captureAudio) {
        [self setupAudioCapture];
        if (_audioSession.inputs.count == 0 || _audioSession.outputs.count == 0) {
            _lastError = @"Microphone unavailable. Check microphone access in System Settings or turn off the Mac microphone.";
            return -1;
        }
    }
    // Start asset writer
    if (![_assetWriter startWriting]) {
        _lastError = [NSString stringWithFormat:@"Failed to start writing: %@", _assetWriter.error];
        return -1;
    }
    [_assetWriter startSessionAtSourceTime:kCMTimeZero];
    
    // Reset first frame tracking - use a common time base for both audio and video
    _hasFirstFrame = NO;
    _firstFrameTime = kCMTimeZero;
    _hasFirstAudio = NO;
    _firstAudioTime = kCMTimeZero;
    
    // CRITICAL: Set recording flag BEFORE starting capture so audio frames aren't dropped
    _isRecording = YES;
    _startTime = NSProcessInfo.processInfo.systemUptime;
    
    if (_audioSession.inputs.count > 0) [_audioSession startRunning];
    
    // Start capture (should be instant since stream and audio are already initialized)
    [_stream startCaptureWithCompletionHandler:^(NSError *error) {
        if (error) {
            weakSelf.lastError = [NSString stringWithFormat:@"Failed to start capture: %@", error.localizedDescription];
            weakSelf.isRecording = NO;
            [weakSelf.audioSession stopRunning];
            [weakSelf.assetWriter cancelWriting];
            result = -1;
        } else {
            result = 0;
        }
        dispatch_semaphore_signal(semaphore);
    }];
    
    // Wait for completion
    dispatch_semaphore_wait(semaphore, DISPATCH_TIME_FOREVER);
    return result;
}

- (int32_t)stop {
    if (!_isRecording) {
        _lastError = @"Not recording";
        return -1;
    }
    
    __block SCRecorderImpl *weakSelf = self;
    dispatch_semaphore_t semaphore = dispatch_semaphore_create(0);
    __block int32_t result = 0;
    
    NSTimeInterval heldDuration = NSProcessInfo.processInfo.systemUptime - _startTime;
    [_stream stopCaptureWithCompletionHandler:^(NSError *error) {
        if (error) {
            weakSelf.lastError = [NSString stringWithFormat:@"Failed to stop capture: %@", error.localizedDescription];
            result = -1;
        }
        
        [weakSelf.audioSession stopRunning];
        // Finish after the last queued screen and microphone samples. Ending at release
        // keeps a static screen visible for the duration of the hold.
        dispatch_async(weakSelf.sampleQueue, ^{
            weakSelf.isRecording = NO;
            if (!weakSelf.lastVideoFrame || weakSelf.assetWriter.status != AVAssetWriterStatusWriting) {
                weakSelf.lastError = weakSelf.assetWriter.error.localizedDescription ?: @"The take ended before its first screen frame.";
                if (weakSelf.assetWriter.status == AVAssetWriterStatusWriting) [weakSelf.assetWriter cancelWriting];
                result = -1;
                dispatch_semaphore_signal(semaphore);
                return;
            }
            CMTime end = CMTimeMakeWithSeconds(heldDuration, 60000);
            CMTime last = CMSampleBufferGetPresentationTimeStamp(weakSelf.lastVideoFrame);
            CMTime frame = CMTimeMake(1, weakSelf.fps);
            CMTime tail = CMTimeSubtract(end, frame);
            if (CMTimeCompare(tail, last) > 0 && weakSelf.videoInput.readyForMoreMediaData) {
                CMSampleTimingInfo timing = { frame, tail, kCMTimeInvalid };
                CMSampleBufferRef repeat = NULL;
                if (CMSampleBufferCreateCopyWithNewTiming(kCFAllocatorDefault, weakSelf.lastVideoFrame, 1, &timing, &repeat) == noErr) {
                    [weakSelf.videoInput appendSampleBuffer:repeat];
                    CFRelease(repeat);
                }
            }
            [weakSelf.assetWriter endSessionAtSourceTime:end];
            [weakSelf.videoInput markAsFinished];
            if (weakSelf.audioInput) [weakSelf.audioInput markAsFinished];
            [weakSelf.assetWriter finishWritingWithCompletionHandler:^{
                if (weakSelf.assetWriter.status != AVAssetWriterStatusCompleted) {
                    weakSelf.lastError = weakSelf.assetWriter.error.localizedDescription ?: @"Could not finish the recording.";
                    result = -1;
                } else {
                    weakSelf.finalDuration = heldDuration;
                }
                dispatch_semaphore_signal(semaphore);
            }];
        });
    }];
    
    dispatch_semaphore_wait(semaphore, DISPATCH_TIME_FOREVER);
    return result;
}

- (double)duration {
    if (_isRecording) {
        return NSProcessInfo.processInfo.systemUptime - _startTime;
    } else if (_finalDuration > 0) {
        return _finalDuration;
    }
    return 0.0;
}

- (void)setupAudioCapture {
    _audioSession = [[AVCaptureSession alloc] init];
    
    // Get audio device
    // Note: Since this app requires macOS 12.3+ (ScreenCaptureKit), we use the default device
    // User can specify a device ID if they want a specific one
    AVCaptureDevice *audioDevice = nil;
    
    // If user specified a device ID, try to get that specific device
    if (_audioDeviceID && _audioDeviceID.length > 0) {
        audioDevice = [AVCaptureDevice deviceWithUniqueID:_audioDeviceID];
        if (audioDevice) {
            LOG_INFO(@"🎤 Using user-selected audio input: %@", audioDevice.localizedName);
        } else {
            LOG_WARN(@"⚠️ Specified audio device ID not found: %@, falling back to default", _audioDeviceID);
        }
    }
    
    // Fallback to default device
    if (!audioDevice) {
        audioDevice = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeAudio];
    }
    
    if (!audioDevice) {
        LOG_WARN(@"⚠️ No microphone found, continuing without audio");
        return;
    }
    
    // Log the selected device (INFO level so it's always visible) - only if not already logged above
    if (!_audioDeviceID || _audioDeviceID.length == 0) {
        LOG_INFO(@"🎤 Using audio input: %@", audioDevice.localizedName);
    }
    
    NSError *error = nil;
    AVCaptureDeviceInput *audioInput = [AVCaptureDeviceInput deviceInputWithDevice:audioDevice error:&error];
    if (error || !audioInput) {
        LOG_WARN(@"⚠️ Failed to create audio input: %@", error.localizedDescription);
        return;
    }
    
    if ([_audioSession canAddInput:audioInput]) {
        [_audioSession addInput:audioInput];
    } else {
        LOG_WARN(@"⚠️ Cannot add audio input to session");
        return;
    }
    
    // Setup audio output
    AVCaptureAudioDataOutput *audioOutput = [[AVCaptureAudioDataOutput alloc] init];
    [audioOutput setSampleBufferDelegate:self queue:_sampleQueue];
    
    if ([_audioSession canAddOutput:audioOutput]) {
        [_audioSession addOutput:audioOutput];
    } else {
        LOG_WARN(@"⚠️ Cannot add audio output to session");
        return;
    }
    
    LOG_INFO(@"Microphone configured for the next take");
}

// AVCaptureAudioDataOutputSampleBufferDelegate method
- (void)captureOutput:(AVCaptureOutput *)output didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer fromConnection:(AVCaptureConnection *)connection {
    if (!_isRecording || !_audioInput) {
        return;
    }
    
    if (_audioInput.readyForMoreMediaData) {
        // Get the original presentation timestamp
        CMTime originalTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
        
        // On first audio frame, establish common time base (should match video)
        // If video frame came first, use its time base; otherwise establish our own
        if (!_hasFirstAudio && !_hasFirstFrame) {
            _firstFrameTime = originalTime;  // Establish common time base
            _firstAudioTime = originalTime;
            _hasFirstAudio = YES;
            _hasFirstFrame = YES;  // Mark that we've established the time base
        } else if (!_hasFirstAudio) {
            // Video started first, sync to its time base
            _firstAudioTime = _firstFrameTime;
            _hasFirstAudio = YES;
        }
        
        // Calculate adjusted time (relative to common time base = zero)
        CMTime adjustedTime = CMTimeSubtract(originalTime, _firstFrameTime);
        
        // Create new sample buffer with adjusted timestamp
        CMSampleBufferRef adjustedBuffer = NULL;
        CMSampleTimingInfo timingInfo;
        timingInfo.presentationTimeStamp = adjustedTime;
        timingInfo.decodeTimeStamp = kCMTimeInvalid;
        timingInfo.duration = CMSampleBufferGetDuration(sampleBuffer);
        
        OSStatus status = CMSampleBufferCreateCopyWithNewTiming(
            kCFAllocatorDefault,
            sampleBuffer,
            1,
            &timingInfo,
            &adjustedBuffer
        );
        
        if (status == noErr && adjustedBuffer != NULL) {
            BOOL success = [_audioInput appendSampleBuffer:adjustedBuffer];
            if (!success) {
                LOG_WARN(@"⚠️ Failed to append audio sample buffer");
            } else {
            }
            CFRelease(adjustedBuffer);
        } else {
            LOG_ERROR(@"❌ Failed to create adjusted audio sample buffer (status: %d)", status);
        }
    }
}

// SCStreamOutput delegate method
- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer ofType:(SCStreamOutputType)type {
    if (type == SCStreamOutputTypeScreen && _isRecording) {
        // Idle and transition notifications can be valid CMSampleBuffers with no image.
        NSArray *attachments = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
        NSNumber *status = attachments.firstObject[SCStreamFrameInfoStatus];
        if (!CMSampleBufferIsValid(sampleBuffer) || !CMSampleBufferGetImageBuffer(sampleBuffer) ||
            !status || status.integerValue != SCFrameStatusComplete) return;
        if (_videoInput.readyForMoreMediaData) {
            // Get the original presentation timestamp
            CMTime originalTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
            
            // On first frame, record the start time offset
            if (!_hasFirstFrame) {
                _firstFrameTime = originalTime;
                _hasFirstFrame = YES;
            }
            
            // Calculate adjusted time (relative to first frame = zero)
            CMTime adjustedTime = CMTimeSubtract(originalTime, _firstFrameTime);
            
            // Create new sample buffer with adjusted timestamp
            CMSampleBufferRef adjustedBuffer = NULL;
            CMSampleTimingInfo timingInfo;
            timingInfo.presentationTimeStamp = adjustedTime;
            timingInfo.decodeTimeStamp = kCMTimeInvalid;
            timingInfo.duration = CMTimeMake(1, _fps);
            
            OSStatus status = CMSampleBufferCreateCopyWithNewTiming(
                kCFAllocatorDefault,
                sampleBuffer,
                1,
                &timingInfo,
                &adjustedBuffer
            );
            
            if (status == noErr && adjustedBuffer != NULL) {
                if ([_videoInput appendSampleBuffer:adjustedBuffer]) {
                    if (_lastVideoFrame) CFRelease(_lastVideoFrame);
                    _lastVideoFrame = adjustedBuffer;
                } else {
                    LOG_ERROR(@"Could not append a screen frame: %@", _assetWriter.error);
                    CFRelease(adjustedBuffer);
                }
            }
        }
    }
}

- (void)dealloc {
    if (_lastVideoFrame) CFRelease(_lastVideoFrame);
}

@end

// Convert top-left CSS points in the frameless overlay into display-local points.
uint32_t sc_frame_on_display(void *pointer, SCCaptureRegion *frame) {
    NSWindow *window = (__bridge NSWindow *)pointer;
    NSScreen *screen = window.screen;
    if (!screen || !frame->width || !frame->height) return 0;
    NSRect content = [window contentRectForFrameRect:window.frame];
    NSRect selection = NSMakeRect(NSMinX(content) + frame->x,
                                  NSMaxY(content) - frame->y - frame->height,
                                  frame->width, frame->height);
    if (!NSContainsRect(screen.frame, selection)) return 0;
    frame->x = (uint32_t)lround(NSMinX(selection) - NSMinX(screen.frame));
    frame->y = (uint32_t)lround(NSMaxY(screen.frame) - NSMaxY(selection));
    return [screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
}

// C API implementation

struct SCRecorder {
    void *impl; // Opaque pointer to SCRecorderImpl
};

API_AVAILABLE(macos(12.3))
SCRecorder* sc_recorder_create(
    const char* output_path, const SCCaptureRegion* region, uint32_t fps, uint32_t quality,
    uint32_t display_id, bool capture_audio, const char* audio_device_id, bool capture_cursor,
    char* error, size_t error_size
) {
    @autoreleasepool {
        SCRecorderImpl *impl = [SCRecorderImpl new];
        if (![impl configurePath:output_path region:region cursor:capture_cursor fps:fps quality:quality
                       displayID:display_id captureAudio:capture_audio audioDeviceID:audio_device_id]) {
            snprintf(error, error_size, "%s", (impl.lastError ?: @"Could not prepare the recorder.").UTF8String);
            return NULL;
        }

        SCRecorder *recorder = (SCRecorder*)malloc(sizeof(SCRecorder));
        recorder->impl = (__bridge_retained void*)impl;
        return recorder;
    }
}

API_AVAILABLE(macos(12.3))
int32_t sc_recorder_start(SCRecorder* recorder) {
    @autoreleasepool {
        if (!recorder) return -1;
        SCRecorderImpl *impl = (__bridge SCRecorderImpl*)(recorder->impl);
        return [impl start];
    }
}

API_AVAILABLE(macos(12.3))
int32_t sc_recorder_stop(SCRecorder* recorder) {
    @autoreleasepool {
        if (!recorder) return -1;
        SCRecorderImpl *impl = (__bridge SCRecorderImpl*)(recorder->impl);
        return [impl stop];
    }
}

API_AVAILABLE(macos(12.3))
double sc_recorder_duration(SCRecorder* recorder) {
    @autoreleasepool {
        if (!recorder) return 0.0;
        SCRecorderImpl *impl = (__bridge SCRecorderImpl*)(recorder->impl);
        return [impl duration];
    }
}

API_AVAILABLE(macos(12.3))
void sc_recorder_free(SCRecorder* recorder) {
    @autoreleasepool {
        if (recorder) {
            SCRecorderImpl *impl = (__bridge_transfer SCRecorderImpl*)(recorder->impl);
            (void)impl; // Just to release it
            free(recorder);
        }
    }
}

API_AVAILABLE(macos(12.3))
void sc_recorder_set_callback(
    SCRecorder* recorder,
    SCRecorderCallback callback,
    void* user_data
) {
    // TODO: Implement callback system
    (void)recorder;
    (void)callback;
    (void)user_data;
}

API_AVAILABLE(macos(12.3))
const char* sc_recorder_last_error(SCRecorder* recorder) {
    @autoreleasepool {
        if (!recorder) return NULL;
        SCRecorderImpl *impl = (__bridge SCRecorderImpl*)(recorder->impl);
        if (impl.lastError) {
            return [impl.lastError UTF8String];
        }
        return NULL;
    }
}

// Audio device management functions

typedef struct {
    char* device_id;
    char* device_name;
    bool is_default;
    bool is_builtin;
} AudioDeviceInfo;

typedef struct {
    AudioDeviceInfo* devices;
    size_t count;
} AudioDeviceList;

AudioDeviceList* sc_get_audio_devices(void) {
    @autoreleasepool {
        // Get default audio device
        // Note: Since this app requires macOS 12.3+, we just return the default device
        AVCaptureDevice *defaultDevice = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeAudio];
        
        AudioDeviceList* list = (AudioDeviceList*)malloc(sizeof(AudioDeviceList));
        
        if (defaultDevice) {
            list->count = 1;
            list->devices = (AudioDeviceInfo*)calloc(1, sizeof(AudioDeviceInfo));
            
            // Copy device ID
            const char *idStr = [defaultDevice.uniqueID UTF8String];
            list->devices[0].device_id = strdup(idStr);
            
            // Copy device name
            const char *nameStr = [defaultDevice.localizedName UTF8String];
            list->devices[0].device_name = strdup(nameStr);
            
            // Mark as default and check if built-in
            list->devices[0].is_default = true;
            NSString *deviceID = defaultDevice.uniqueID;
            list->devices[0].is_builtin = [deviceID isEqualToString:@"BuiltInMicrophoneDevice"];
        } else {
            list->count = 0;
            list->devices = NULL;
        }
        
        return list;
    }
}

void sc_free_audio_device_list(AudioDeviceList* list) {
    if (!list) return;
    
    for (size_t i = 0; i < list->count; i++) {
        free(list->devices[i].device_id);
        free(list->devices[i].device_name);
    }
    free(list->devices);
    free(list);
}

