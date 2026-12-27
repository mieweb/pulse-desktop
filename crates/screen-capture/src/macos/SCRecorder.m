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
#import <CoreAudio/AudioHardwareBase.h>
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

static BOOL validSource(CGRect source, CGSize size) {
    return !CGRectIsEmpty(source) && CGRectContainsRect((CGRect){CGPointZero, size}, source);
}

// Both paths use the exact selected display and exclude Pulse's own windows.
static SCContentFilter *displayFilter(SCShareableContent *content, CGDirectDisplayID selectedID,
                                      CGRect source) API_AVAILABLE(macos(12.3)) {
    for (SCDisplay *display in content.displays) {
        if (display.displayID != selectedID) continue;
        if (!validSource(source, CGSizeMake(display.width, display.height))) return nil;
        NSMutableArray *ownApps = [NSMutableArray array];
        for (SCRunningApplication *app in content.applications) {
            if (app.processID == NSProcessInfo.processInfo.processIdentifier) [ownApps addObject:app];
        }
        return [[SCContentFilter alloc] initWithDisplay:display excludingApplications:ownApps exceptingWindows:@[]];
    }
    return nil;
}

static SCStreamConfiguration *previewConfiguration(SCCaptureRegion region) API_AVAILABLE(macos(14.0)) {
    if (!region.width || !region.height) return nil; // An unset sourceRect means the entire display.
    SCStreamConfiguration *config = [SCStreamConfiguration new];
    config.sourceRect = CGRectMake(region.x, region.y, region.width, region.height);
    // Small frames otherwise occupy only the top left of a padded screenshot.
    config.scalesToFit = YES;
    config.width = 270;
    config.height = 480;
    config.showsCursor = YES;
    return config;
}

static NSData *previewJPEG(CGImageRef image, SCStreamConfiguration *config) API_AVAILABLE(macos(14.0)) {
    if (!image || CGImageGetWidth(image) != config.width || CGImageGetHeight(image) != config.height) return nil;
    NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithCGImage:image];
    return [bitmap representationUsingType:NSBitmapImageFileTypeJPEG
                              properties:@{ NSImageCompressionFactor: @0.65 }];
}

size_t sc_preview_jpeg(uint32_t displayID, SCCaptureRegion region, uint8_t *buffer, size_t capacity) {
    @autoreleasepool {
        if (@available(macOS 14.0, *)) {
            if (!displayID || !buffer || !capacity || !CGPreflightScreenCaptureAccess()) return 0;
            SCStreamConfiguration *config = previewConfiguration(region);
            if (!config) return 0;

            // One-shot capture has no cancellation API. A slow completion keeps
            // the slot until it finishes, even after the caller stops waiting.
            static dispatch_once_t once;
            static dispatch_semaphore_t slot;
            dispatch_once(&once, ^{ slot = dispatch_semaphore_create(1); });
            if (dispatch_semaphore_wait(slot, DISPATCH_TIME_NOW)) return 0;

            dispatch_semaphore_t done = dispatch_semaphore_create(0);
            __block NSData *jpeg = nil;
            void (^finish)(NSData *) = ^(NSData *data) {
                jpeg = data;
                dispatch_semaphore_signal(slot);
                dispatch_semaphore_signal(done);
            };
            NSTimeInterval deadline = NSProcessInfo.processInfo.systemUptime + 1;
            [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *error) {
                SCContentFilter *filter = error ? nil : displayFilter(content, displayID, config.sourceRect);
                if (!filter || NSProcessInfo.processInfo.systemUptime >= deadline) {
                    finish(nil);
                    return;
                }
                [SCScreenshotManager captureImageWithFilter:filter configuration:config
                    completionHandler:^(CGImageRef image, NSError *failure) {
                        finish(failure ? nil : previewJPEG(image, config));
                    }];
            }];
            if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC))) return 0;
            if (!jpeg.length || jpeg.length >= capacity) return 0;
            memcpy(buffer, jpeg.bytes, jpeg.length);
            return jpeg.length;
        }
        return 0;
    }
}

bool sc_system_audio_available(void) {
    if (@available(macOS 13.0, *)) return true;
    return false;
}

static void configureSystemAudio(SCStreamConfiguration *config) API_AVAILABLE(macos(13.0)) {
    config.capturesAudio = YES;
    config.excludesCurrentProcessAudio = YES;
    config.sampleRate = 48000;
    config.channelCount = 2;
}

static NSDictionary *aacSettings(SCAudioSource source) {
    return @{
        AVFormatIDKey: @(kAudioFormatMPEG4AAC),
        AVSampleRateKey: @48000,
        AVNumberOfChannelsKey: source == SCAudioSystem ? @2 : @1,
        AVEncoderBitRateKey: source == SCAudioSystem ? @192000 : @128000,
    };
}

// Let AVFoundation convert the device's native PCM (including packed 24-bit
// USB microphones) to a single, unambiguous format before handing it to AAC.
static NSDictionary *microphonePCMSettings(void) {
    return @{
        AVFormatIDKey: @(kAudioFormatLinearPCM),
        AVSampleRateKey: @48000,
        AVNumberOfChannelsKey: @1,
        AVLinearPCMBitDepthKey: @16,
        AVLinearPCMIsFloatKey: @NO,
        AVLinearPCMIsBigEndianKey: @NO,
        AVLinearPCMIsNonInterleaved: @NO
    };
}

static AVCaptureAudioDataOutput *createMicrophoneOutput(void) {
    AVCaptureAudioDataOutput *output = [[AVCaptureAudioDataOutput alloc] init];
    output.audioSettings = microphonePCMSettings();
    return output;
}

API_AVAILABLE(macos(12.3))
@interface SCRecorderImpl : NSObject <SCStreamOutput, SCStreamDelegate, AVCaptureAudioDataOutputSampleBufferDelegate>

@property (nonatomic, strong) SCStream *stream;
@property (nonatomic, strong) SCContentFilter *filter;
@property (nonatomic, strong) SCStreamConfiguration *streamConfig;
@property (nonatomic, assign) CGDirectDisplayID regionDisplayID;
@property (nonatomic, assign) CGSize displaySize;
@property (atomic, assign) BOOL panTimedOut;
@property (nonatomic, strong) AVAssetWriter *assetWriter;
@property (nonatomic, strong) AVAssetWriterInput *videoInput;
@property (nonatomic, strong) AVAssetWriterInput *audioInput;
@property (nonatomic, strong) AVCaptureSession *audioSession;
@property (nonatomic, strong) NSString *outputPath;
@property (nonatomic, strong) NSString *lastError;
@property (nonatomic, strong) NSString *audioDeviceID;  // User-selected audio device ID
@property (nonatomic, assign) NSTimeInterval startTime;
// Written at shutter release, possibly while another worker is waiting for a pan.
@property (atomic, assign) NSTimeInterval stopTime;
@property (nonatomic, assign) CMTime firstFrameTime;
@property (nonatomic, assign) BOOL hasFirstFrame;
@property (nonatomic, assign) CMSampleBufferRef lastVideoFrame;
@property (nonatomic, strong) dispatch_queue_t sampleQueue;
@property (nonatomic, assign) BOOL isRecording;
@property (nonatomic, assign) SCAudioSource audioSource;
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
                   audioSource:(SCAudioSource)audioSource
                audioDeviceID:(const char*)audioDeviceID;
- (int32_t)start;
- (int32_t)panTo:(SCCaptureRegion)region displayID:(uint32_t)displayID bounds:(CGSize)bounds;
- (int32_t)stop;
- (double)duration;

@end

@implementation SCRecorderImpl

// Always use the take's encoding dimensions, timing, cursor and audio settings.
// ScreenCaptureKit can keep the previous configuration while a pan is pending.
- (SCStreamConfiguration *)configurationForSource:(CGRect)source cursor:(BOOL)cursor {
    SCStreamConfiguration *config = [SCStreamConfiguration new];
    config.width = _width;
    config.height = _height;
    config.minimumFrameInterval = CMTimeMake(1, _fps);
    config.queueDepth = 5;
    config.pixelFormat = kCVPixelFormatType_32BGRA;
    config.showsCursor = cursor;
    config.sourceRect = source;
    if (@available(macOS 13.0, *)) {
        if (_audioSource == SCAudioSystem) configureSystemAudio(config);
    }
    return config;
}

- (BOOL)configurePath:(const char*)path
                        region:(const SCCaptureRegion*)region
                        cursor:(BOOL)cursor
                           fps:(uint32_t)f
                       quality:(uint32_t)q
                     displayID:(uint32_t)displayID
                   audioSource:(SCAudioSource)audioSource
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
        if (!validSource(source, localBounds.size)) {
            _lastError = @"The selected display or frame changed. Choose the frame again.";
            return NO;
        }
        _regionDisplayID = region ? selectedID : 0;
        _displaySize = localBounds.size;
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
        if (audioSource == SCAudioSystem && !sc_system_audio_available()) {
            _lastError = @"Recording Mac system audio requires macOS 13 or later.";
            return NO;
        }
        _audioSource = audioSource;
        _sampleQueue = dispatch_queue_create("com.pulse.mediaSamples", DISPATCH_QUEUE_SERIAL);
        _audioDeviceID = audioDeviceID ? [NSString stringWithUTF8String:audioDeviceID] : nil;
        _isRecording = NO;
        _hasFirstFrame = NO;
        _firstFrameTime = kCMTimeZero;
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
        if (audioSource != SCAudioOff) {
            _audioInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio
                                                             outputSettings:aacSettings(audioSource)];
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
            
            _filter = displayFilter(content, selectedID, source);
            if (!_filter) {
                _lastError = @"Wake or reconnect the selected display, then choose the frame again.";
                dispatch_semaphore_signal(semaphore);
                return;
            }

            _streamConfig = [self configurationForSource:source cursor:cursor];
            
            // Create stream (but don't start it yet)
            _stream = [[SCStream alloc] initWithFilter:_filter
                                         configuration:_streamConfig
                                              delegate:self];
            
            NSError *streamError = nil;
            BOOL added = [_stream addStreamOutput:self type:SCStreamOutputTypeScreen
                                sampleHandlerQueue:_sampleQueue error:&streamError];
            if (@available(macOS 13.0, *)) {
                if (added && audioSource == SCAudioSystem) {
                    added = [_stream addStreamOutput:self type:SCStreamOutputTypeAudio
                                 sampleHandlerQueue:_sampleQueue error:&streamError];
                }
            }
            if (!added) {
                _lastError = streamError.localizedDescription ?: @"Could not add a screen or audio output.";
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
    
    if (_audioSource == SCAudioMicrophone) {
        [self setupAudioCapture];
        if (_audioSession.inputs.count == 0 || _audioSession.outputs.count == 0) {
            _lastError = _lastError ?: @"Microphone unavailable. Check microphone access in System Settings or turn off the Mac microphone.";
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

- (int32_t)panTo:(SCCaptureRegion)region displayID:(uint32_t)displayID bounds:(CGSize)bounds {
    if (!_isRecording || !_stream || !_regionDisplayID) {
        _lastError = @"Start a region recording before panning.";
        return -1;
    }
    if (self.panTimedOut) return -1;
    CGRect source = CGRectMake(region.x, region.y, region.width, region.height);
    CGRect current = _streamConfig.sourceRect;
    if (displayID != _regionDisplayID || !CGSizeEqualToSize(bounds, _displaySize) ||
        !CGSizeEqualToSize(source.size, current.size) || !validSource(source, bounds)) {
        _lastError = @"Keep the same frame size and stay on the selected display.";
        return -1;
    }
    if (CGRectEqualToRect(source, current)) return 0;

    SCStreamConfiguration *next = [self configurationForSource:source cursor:_streamConfig.showsCursor];
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    __block BOOL applied = NO;
    [_stream updateConfiguration:next completionHandler:^(NSError *error) {
        applied = error == nil;
        dispatch_semaphore_signal(done);
    }];
    // Never block Stop indefinitely. A late callback cannot touch this recorder.
    // Freeze at the last known image if the actual crop becomes uncertain.
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC))) {
        self.panTimedOut = YES;
        _lastError = @"Moving the capture frame timed out. Video is frozen. Stop this take and try again.";
        return -1;
    }
    if (!applied) {
        _lastError = @"The Mac could not move the capture frame. Try again.";
        return -1;
    }
    _streamConfig = next;
    return 0;
}

- (void)markStop {
    @synchronized (self) {
        if (!self.stopTime) self.stopTime = NSProcessInfo.processInfo.systemUptime;
    }
}

- (int32_t)stop {
    if (!_isRecording) {
        _lastError = @"Not recording";
        return -1;
    }
    
    __block SCRecorderImpl *weakSelf = self;
    dispatch_semaphore_t semaphore = dispatch_semaphore_create(0);
    __block int32_t result = 0;
    
    [self markStop]; // Also covers callers that stop without a pending pan.
    NSTimeInterval heldDuration = self.stopTime - _startTime;
    [_stream stopCaptureWithCompletionHandler:^(NSError *error) {
        if (error) {
            weakSelf.lastError = [NSString stringWithFormat:@"Failed to stop capture: %@", error.localizedDescription];
            result = -1;
        }
        
        [weakSelf.audioSession stopRunning];
        // Finish after the last queued screen and audio samples. Ending at release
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
        NSTimeInterval end = self.stopTime ?: NSProcessInfo.processInfo.systemUptime;
        return end - _startTime;
    } else if (_finalDuration > 0) {
        return _finalDuration;
    }
    return 0.0;
}

- (void)setupAudioCapture {
    _audioSession = [[AVCaptureSession alloc] init];
    
    AVCaptureDevice *audioDevice = _audioDeviceID.length
        ? [AVCaptureDevice deviceWithUniqueID:_audioDeviceID]
        : [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeAudio];
    if (!audioDevice.isConnected || ![audioDevice hasMediaType:AVMediaTypeAudio]) {
        if (_audioDeviceID.length) {
            _lastError = @"The selected microphone is unavailable. Reconnect it or choose another input in Microphone settings.";
        }
        return;
    }
    LOG_INFO(@"Using microphone: %@", audioDevice.localizedName);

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
    
    AVCaptureAudioDataOutput *audioOutput = createMicrophoneOutput();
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
    if (_audioSource == SCAudioMicrophone) [self appendAudio:sampleBuffer];
}

// Retain the incoming PCM format, including ScreenCaptureKit's non-interleaved Float32
// channels. AVAssetWriter converts it to AAC on the same clock as the screen frames.
- (void)appendAudio:(CMSampleBufferRef)sampleBuffer {
    if (!_isRecording || self.stopTime || !_audioInput.readyForMoreMediaData || !CMSampleBufferDataIsReady(sampleBuffer)) {
        return;
    }

    CMAudioFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sampleBuffer);
    const AudioStreamBasicDescription *pcm = format ? CMAudioFormatDescriptionGetStreamBasicDescription(format) : NULL;
    if (!pcm || pcm->mFormatID != kAudioFormatLinearPCM || pcm->mSampleRate <= 0) {
        LOG_WARN(@"Skipping an invalid audio sample.");
        return;
    }
    // A single timing entry describes each PCM frame. The buffer's duration
    // already includes all its frames and would multiply the duration again.
    CMSampleTimingInfo timing;
    OSStatus status = CMSampleBufferGetSampleTimingInfo(sampleBuffer, 0, &timing);
    if (status != noErr || !CMTIME_IS_NUMERIC(timing.presentationTimeStamp)) {
        LOG_WARN(@"Invalid audio timing (status: %d)", status);
        return;
    }
    timing.duration = CMTimeMake(1, (int32_t)pcm->mSampleRate);
    if (!_hasFirstFrame) {
        _firstFrameTime = timing.presentationTimeStamp;
        _hasFirstFrame = YES;
    }
    timing.presentationTimeStamp = CMTimeSubtract(timing.presentationTimeStamp, _firstFrameTime);
    if (CMTIME_IS_NUMERIC(timing.decodeTimeStamp)) {
        timing.decodeTimeStamp = CMTimeSubtract(timing.decodeTimeStamp, _firstFrameTime);
    }

    CMSampleBufferRef adjusted = NULL;
    status = CMSampleBufferCreateCopyWithNewTiming(kCFAllocatorDefault, sampleBuffer, 1, &timing, &adjusted);
    if (status != noErr || !adjusted) {
        LOG_ERROR(@"Could not retime audio (status: %d)", status);
        return;
    }
    if (![_audioInput appendSampleBuffer:adjusted]) {
        LOG_WARN(@"Could not append audio: %@", _assetWriter.error);
    }
    CFRelease(adjusted);
}

// SCStreamOutput delegate method
- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer ofType:(SCStreamOutputType)type {
    if (@available(macOS 13.0, *)) {
        if (type == SCStreamOutputTypeAudio && _audioSource == SCAudioSystem) {
            [self appendAudio:sampleBuffer];
            return;
        }
    }
    if (type == SCStreamOutputTypeScreen && _isRecording && !self.stopTime && !self.panTimedOut) {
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
    uint32_t display_id, SCAudioSource audio_source, const char* audio_device_id, bool capture_cursor,
    char* error, size_t error_size
) {
    @autoreleasepool {
        SCRecorderImpl *impl = [SCRecorderImpl new];
        if (![impl configurePath:output_path region:region cursor:capture_cursor fps:fps quality:quality
                       displayID:display_id audioSource:audio_source audioDeviceID:audio_device_id]) {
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
int32_t sc_recorder_pan(SCRecorder* recorder, uint32_t displayID, SCCaptureRegion region) {
    @autoreleasepool {
        if (!recorder) return -1;
        SCRecorderImpl *impl = (__bridge SCRecorderImpl*)(recorder->impl);
        return [impl panTo:region displayID:displayID bounds:CGDisplayBounds(displayID).size];
    }
}

API_AVAILABLE(macos(12.3))
void sc_recorder_mark_stop(SCRecorder* recorder) {
    @autoreleasepool {
        if (!recorder) return;
        SCRecorderImpl *impl = (__bridge SCRecorderImpl*)(recorder->impl);
        [impl markStop];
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
        NSArray<AVCaptureDeviceType> *types;
        if (@available(macOS 14.0, *)) {
            types = @[AVCaptureDeviceTypeMicrophone, AVCaptureDeviceTypeExternal];
        }
#if __MAC_OS_X_VERSION_MIN_REQUIRED < 140000
        else {
            types = @[AVCaptureDeviceTypeBuiltInMicrophone, AVCaptureDeviceTypeExternalUnknown];
        }
#endif
        AVCaptureDeviceDiscoverySession *discovery = [AVCaptureDeviceDiscoverySession
            discoverySessionWithDeviceTypes:types mediaType:AVMediaTypeAudio
            position:AVCaptureDevicePositionUnspecified];
        AVCaptureDevice *defaultDevice = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeAudio];
        NSArray<AVCaptureDevice *> *devices = discovery.devices;
        AudioDeviceList *list = calloc(1, sizeof(AudioDeviceList));
        if (!list) return NULL;
        list->devices = calloc(devices.count, sizeof(AudioDeviceInfo));
        if (devices.count && !list->devices) {
            free(list);
            return NULL;
        }
        for (AVCaptureDevice *device in devices) {
            if (!device.isConnected) continue;
            AudioDeviceInfo *info = &list->devices[list->count++];
            info->device_id = strdup(device.uniqueID.UTF8String);
            info->device_name = strdup(device.localizedName.UTF8String);
            info->is_default = [device.uniqueID isEqualToString:defaultDevice.uniqueID];
            info->is_builtin = device.transportType == kAudioDeviceTransportTypeBuiltIn;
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

