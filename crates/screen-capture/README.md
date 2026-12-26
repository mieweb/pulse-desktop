# screen-capture

Cross-platform native video screen capture for Rust.

## Features

- ✅ **Native APIs**: Uses platform-specific APIs for maximum performance
  - **macOS**: ScreenCaptureKit + AVAssetWriter
  - **Windows**: Desktop Duplication API + Media Foundation
- ✅ **Direct MP4 encoding**: No transcoding overhead
- ✅ **Hardware acceleration**: Uses VideoToolbox (macOS) and Media Foundation (Windows)
- ✅ **Retina/HiDPI support**: Proper scaling on high-resolution displays
- ✅ **Low memory**: Streaming architecture, not frame buffering
- ✅ **Clean API**: Simple, ergonomic interface

## Usage

```rust
use screen_capture::{Recorder, RecordingConfig};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = RecordingConfig {
        output_path: "recording.mp4".into(),
        fps: 30,
        quality: 80,
        capture_cursor: true,
        ..Default::default()
    };

    let mut recorder = Recorder::new(config)?;
    
    // Start recording
    recorder.start()?;
    
    // Record for 5 seconds
    std::thread::sleep(std::time::Duration::from_secs(5));
    
    // Stop and save
    let output_path = recorder.stop()?;
    println!("Recording saved to: {:?}", output_path);
    
    Ok(())
}
```

## Region Capture

```rust
use screen_capture::{Recorder, RecordingConfig, CaptureRegion};

let config = RecordingConfig {
    output_path: "region.mp4".into(),
    region: Some(CaptureRegion {
        x: 100,
        y: 100,
        width: 1920,
        height: 1080,
    }),
    ..Default::default()
};

let mut recorder = Recorder::new(config)?;
recorder.start()?;
```

### Pan a recording on macOS

On a blocking worker call `recorder.pan_to(display_id, region)?` during a region recording.
Use the same display and crop dimensions throughout the take. Move only the top-left
origin, in logical points within that display. Coalesce drag events while waiting for a
reply. Publish the new location to the preview only after the call succeeds.

The recorder updates the running ScreenCaptureKit stream in place. The MP4 writer, movie
dimensions, audio inputs and timeline stay active. A rejected update leaves the old crop
in place. If the system fails to acknowledge the move within one second, the recorder
freezes video at the last frame to avoid capturing an uncertain area. Stop the take to
finalize it.

After starting the take, get a `StopMarker` from `recorder.stop_marker()` before sharing
the recorder with the pan worker. At shutter release or remote Stop, call `marker.mark()`
before waiting for an in-flight update. This sets the MP4 end time and stops accepting
new video and audio samples. Once the update returns, call `recorder.stop()` to finalize
the file. Each take uses a new recorder and marker.

## Recording audio

For microphone recording, enable `capture_microphone` and leave `microphone_device_id` unset
for the default input or choose an enumerated device. On macOS 13 and later, the picker also
offers `SYSTEM_AUDIO_ID` for stereo playback from other apps across the Mac. It captures
audio outside the frame as well. This mode excludes the current process and never opens a
microphone. Setting `capture_microphone` to false disables both sources, including during
iPhone narration. The app starts with the default microphone on each launch.

Run `bash tests/macos-microphone.sh` with Xcode, ffmpeg, ffprobe and Python 3 to check
microphone conversion and stereo system audio with generated tones. This test opens no devices.

## Portrait preview

On macOS 14 and later, call `preview_jpeg(display_id, region)` from a blocking worker to
get one 270 × 480 JPEG of the selected portrait region. The coordinates are points
measured from the display’s top left. Preview excludes this app’s windows, uses no
microphone or temporary file and can run alongside a recording. Missing permission,
an invalid display or crop, or a busy or slow capture returns an error. The caller
waits up to one second for ScreenCaptureKit.

Run `bash tests/macos-preview.sh` to check crop bounds, live pan acknowledgments and errors,
preservation of stream settings, the MP4 end time when a pan stalls, and the JPEG encoder
on synthetic input. This test opens no display and needs no capture permission.

For an integration check, run `bash tests/macos-region.sh` from a terminal that already has
Screen Recording access. An isolated window draws red and green bands surrounded by blue.
The test restricts capture to that window and disables cursor and microphone capture. It
pans to a second pair of bands with reversed colors during one H.264 recording. It checks
both ends of the movie and the corresponding JPEGs for the expected colors, rejecting
blue pixels outside the crop and blank edges caused by incorrect scaling.

## Platform Requirements

### macOS
- macOS 12.3+ for recording, macOS 14+ for portrait preview
- Screen Recording permission granted

### Windows
- Windows 10+ (for Desktop Duplication API)
- DirectX 11 compatible GPU

## Implementation Status

- [x] API design
- [x] Project structure
- [ ] macOS ScreenCaptureKit implementation
- [ ] Windows Desktop Duplication implementation
- [ ] Audio capture support
- [ ] Pause/resume functionality
- [ ] Multiple monitor selection

## Architecture

```
screen-capture/
├── src/
│   ├── lib.rs           # Public API, cross-platform types
│   ├── macos.rs         # ScreenCaptureKit + AVAssetWriter
│   └── windows.rs       # Desktop Duplication + Media Foundation
├── examples/
│   ├── basic.rs         # Simple recording example
│   └── region.rs        # Region capture example
└── Cargo.toml
```

## License

MIT
