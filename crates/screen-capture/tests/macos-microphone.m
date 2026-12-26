// Drive the microphone and ScreenCaptureKit audio callbacks without opening a device or requesting capture access.
#import "../src/macos/SCRecorder.m"

void rust_log_info(const char *s) {}
void rust_log_debug(const char *s) {}
void rust_log_warn(const char *s) { fprintf(stderr, "%s\n", s); }
void rust_log_error(const char *s) { fprintf(stderr, "%s\n", s); }

// Observe the buffers immediately after retiming, before AAC can mask bad sample durations.
@interface CheckedInput : NSObject
@property (nonatomic, strong) AVAssetWriterInput *writerInput;
@property CMTime expectedTime;
@property CMTime expectedDuration;
@property unsigned appended;
@property unsigned attempts;
@property unsigned timingErrors;
@end

@implementation CheckedInput
- (BOOL)isReadyForMoreMediaData { return self.writerInput.readyForMoreMediaData; }
- (BOOL)appendSampleBuffer:(CMSampleBufferRef)buffer {
    self.attempts++;
    CMTime pts = CMSampleBufferGetPresentationTimeStamp(buffer);
    CMTime duration = CMSampleBufferGetDuration(buffer);
    if (CMTimeCompare(pts, self.expectedTime) || CMTimeCompare(duration, self.expectedDuration)) {
        if (self.timingErrors++ == 0) {
            fprintf(stderr, "Expected time/duration %.6f/%.6f s, got %.6f/%.6f s\n",
                    CMTimeGetSeconds(self.expectedTime), CMTimeGetSeconds(self.expectedDuration),
                    CMTimeGetSeconds(pts), CMTimeGetSeconds(duration));
        }
    }
    BOOL ok = [self.writerInput appendSampleBuffer:buffer];
    if (ok) self.appended++;
    return ok;
}
@end

// Generate identical channels so a stereo-to-mono downmix keeps the tone.
static CMSampleBufferRef tone(CMAudioFormatDescriptionRef format, int rate, int bits, int offset, int frames) {
    size_t stride = CMAudioFormatDescriptionGetStreamBasicDescription(format)->mBytesPerFrame;
    size_t bytes = frames * stride;
    void *samples = malloc(bytes);
    for (int i = 0; i < frames; ++i) {
        double amplitude = 0.4 * sin(2 * M_PI * 997 * (offset + i) / rate);
        if (bits == 16) {
            ((int16_t *)samples)[i] = lrint(amplitude * INT16_MAX);
        } else if (bits == 24) {
            uint32_t value = (int32_t)lrint(amplitude * 8388607);
            for (int j = 0; j < 3; j++) ((uint8_t *)samples)[3 * i + j] = value >> (8 * j);
        } else {
            ((float *)samples)[2 * i] = ((float *)samples)[2 * i + 1] = amplitude;
        }
    }
    CMBlockBufferRef block = NULL;
    assert(CMBlockBufferCreateWithMemoryBlock(NULL, samples, bytes, kCFAllocatorMalloc,
                                             NULL, 0, bytes, 0, &block) == noErr);
    CMSampleTimingInfo timing = { CMTimeMake(1, rate), CMTimeMake(100 * rate + offset, rate), kCMTimeInvalid };
    CMSampleBufferRef buffer = NULL;
    assert(CMSampleBufferCreateReady(NULL, block, format, frames, 1, &timing, 1, &stride, &buffer) == noErr);
    CFRelease(block);
    return buffer;
}

// Two separate float planes, as in a ScreenCaptureKit sample. Distinct tones catch channel swaps.
static CMSampleBufferRef systemTone(CMAudioFormatDescriptionRef format, int offset, int frames) {
    float left[frames], right[frames];
    for (int i = 0; i < frames; ++i) {
        left[i] = 0.4 * sin(2 * M_PI * 997 * (offset + i) / 48000);
        right[i] = 0.4 * sin(2 * M_PI * 1619 * (offset + i) / 48000);
    }
    struct { UInt32 count; AudioBuffer buffers[2]; } planes = {
        2, {{1, (UInt32)sizeof(left), left}, {1, (UInt32)sizeof(right), right}}
    };
    CMSampleBufferRef sample = NULL;
    CMTime pts = CMTimeMake(100 * 48000 + offset, 48000);
    assert(CMAudioSampleBufferCreateWithPacketDescriptions(NULL, NULL, false, NULL, NULL, format,
                                                          frames, pts, NULL, &sample) == noErr);
    assert(CMSampleBufferSetDataBufferFromAudioBufferList(sample, NULL, NULL, 0,
                                                          (AudioBufferList *)&planes) == noErr);
    assert(CMSampleBufferSetDataReady(sample) == noErr);
    return sample;
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 5) return 2;
        BOOL system = !strcmp(argv[4], "system");
        SCAudioSource source = system ? SCAudioSystem : SCAudioMicrophone;
        if (system) {
            if (@available(macOS 13.0, *)) {
                SCStreamConfiguration *config = [SCStreamConfiguration new];
                configureSystemAudio(config);
                assert(config.capturesAudio && config.excludesCurrentProcessAudio);
                assert(config.sampleRate == 48000 && config.channelCount == 2);
            } else { return 77; }
        }
        int rate = atoi(argv[2]), bits = atoi(argv[3]);
        if (bits != 16 && bits != 24 && bits != 32) return 2;
        int channels = bits == 32 ? 2 : 1;
        int stride = (system ? 1 : channels) * bits / 8;
        AudioStreamBasicDescription pcm = {
            .mSampleRate = rate, .mFormatID = kAudioFormatLinearPCM,
            .mFormatFlags = kAudioFormatFlagIsPacked |
                (channels == 1 ? kAudioFormatFlagIsSignedInteger : kAudioFormatFlagIsFloat),
            .mBytesPerPacket = stride, .mFramesPerPacket = 1, .mBytesPerFrame = stride,
            .mChannelsPerFrame = channels, .mBitsPerChannel = bits,
        };
        if (system) pcm.mFormatFlags |= kAudioFormatFlagIsNonInterleaved;
        CMAudioFormatDescriptionRef format = NULL;
        assert(CMAudioFormatDescriptionCreate(NULL, &pcm, 0, NULL, 0, NULL, NULL, &format) == noErr);
        AVAssetWriter *writer = [[AVAssetWriter alloc] initWithURL:[NSURL fileURLWithPath:@(argv[1])]
                                                          fileType:AVFileTypeMPEG4 error:NULL];
        CheckedInput *input = [CheckedInput new];
        input.writerInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio
                                                                outputSettings:aacSettings(source)];
        input.writerInput.expectsMediaDataInRealTime = YES;
        [writer addInput:input.writerInput];
        assert([writer startWriting]);
        [writer startSessionAtSourceTime:kCMTimeZero];

        SCRecorderImpl *recorder = [SCRecorderImpl new];
        recorder.isRecording = YES;
        recorder.audioSource = source;
        recorder.assetWriter = writer;
        recorder.audioInput = (id)input;
        // In one case the first video frame predated audio by 50 ms.
        int lead = channels == 1 ? 0 : rate / 20;
        if (lead) {
            recorder.hasFirstFrame = YES;
            recorder.firstFrameTime = CMTimeMake(100 * rate - lead, rate);
        }
        // Without a capture device the output may report only the format ID.
        // Check the full request separately before injecting synthetic buffers.
        AVCaptureAudioDataOutput *output = createMicrophoneOutput();
        assert([output.audioSettings[AVFormatIDKey] isEqual:@(kAudioFormatLinearPCM)]);
        NSDictionary *settings = microphonePCMSettings();
        assert([settings[AVFormatIDKey] isEqual:@(kAudioFormatLinearPCM)]);
        assert([settings[AVSampleRateKey] isEqual:@48000]);
        assert([settings[AVNumberOfChannelsKey] isEqual:@1]);
        assert([settings[AVLinearPCMBitDepthKey] isEqual:@16]);
        assert([settings[AVLinearPCMIsFloatKey] isEqual:@NO]);
        assert([settings[AVLinearPCMIsBigEndianKey] isEqual:@NO]);
        assert([settings[AVLinearPCMIsNonInterleaved] isEqual:@NO]);
        AVCaptureConnection *connection = output.connections.firstObject;
        unsigned count = 0;
        for (int offset = 0; offset < rate; offset += 512) {
            int n = MIN(512, rate - offset);
            CMSampleBufferRef buffer = system ? systemTone(format, offset, n) : tone(format, rate, bits, offset, n);
            input.expectedTime = CMTimeMake(offset + lead, rate);
            input.expectedDuration = CMSampleBufferGetDuration(buffer);
            for (int i = 0; i < 2000 && !input.isReadyForMoreMediaData; ++i) [NSThread sleepForTimeInterval:0.001];
            assert(input.isReadyForMoreMediaData);
            if (@available(macOS 13.0, *)) {
                [recorder stream:recorder.stream didOutputSampleBuffer:buffer ofType:SCStreamOutputTypeAudio];
            }
            [recorder captureOutput:output didOutputSampleBuffer:buffer fromConnection:connection];
            if (offset + n == rate) {
                // No more microphone or system audio may enter the MP4 while a pan drains.
                SCRecorder handle = { (__bridge void *)recorder };
                sc_recorder_mark_stop(&handle);
                [recorder appendAudio:buffer];
                assert(input.attempts == count + 1);
            }
            CFRelease(buffer);
            count++;
        }
        CFRelease(format);
        [writer endSessionAtSourceTime:CMTimeMake(rate + lead, rate)];
        [input.writerInput markAsFinished];
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        [writer finishWritingWithCompletionHandler:^{ dispatch_semaphore_signal(done); }];
        assert(dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC)) == 0);
        if (writer.status != AVAssetWriterStatusCompleted) {
            NSLog(@"%@", writer.error);
            return 1;
        }
        printf("%u/%u blocks appended, %u timing errors\n", input.appended, count, input.timingErrors);
        return (input.appended == count && !input.timingErrors) ? 0 : 3;
    }
}
