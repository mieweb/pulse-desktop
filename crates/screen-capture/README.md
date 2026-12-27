# screen-capture

Cross-platform native video screen capture for Rust.

## Features

- ✅ **Native APIs**: Uses platform-specific APIs for maximum performance
  - **macOS**: ScreenCaptureKit + AVAssetWriter
  - **Windows**: GDI capture, Media Foundation encoding and WASAPI audio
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

Use Windows 10 version 2004 or later with Media Foundation installed and an interactive
desktop. Windows N editions need the Media Feature Pack. A Windows build uses the MSVC
Rust toolchain and Windows SDK. The recorder uses the primary display only. Display ID
zero selects that monitor. Pass physical pixels measured from its top left.

A take runs on one COM worker. The local shutter arms a stop marker before the worker
initializes audio and the encoder. Releasing during startup cancels the take without
publishing a file. GDI alternates between two reusable bitmaps. Each new frame gets its
actual capture time so an encoder stall extends the previous image. A release during a
copy discards the unfinished frame.

The Media Foundation sink encodes H.264 and optional AAC, using hardware
transforms when available. The crop moves during recording while its size stays fixed.
The encoder rounds dimensions to even pixels and scales down to fit 3840 × 2160. The
selected area must be at least 16 × 16. Pulse writes a temporary `.writing` file next to
the destination and publishes it only after finalization. If the destination was claimed
in the meantime, the error includes the recovery path for the finished movie.

The microphone picker lists active Windows inputs. Choosing **Windows system audio**
records playback through the default output device, including any Pulse sounds.
WASAPI supplies 48 kHz stereo PCM to the AAC encoder. Muting avoids opening an audio
device. The independent preview produces a 270 × 480 JPEG in memory without audio.

Run `cargo test --workspace --locked` from the repository root on Windows. The native
tests encode synthetic frames and PCM, decode both streams, check preview JPEG output
and exercise pan bounds. They also simulate early release, cancellation between the first
frame and microphone start, and a delayed encoder. No test records the desktop or microphone.

Before shipping, use a test account with a blank desktop and generated test content.
Check that the selected area, the preview and the saved movie agree at 100% and 150%
display scaling. Drag the border or grip during a take, then move the frame using
**Ctrl+Alt+Arrow** with Pulse in front. Confirm the border stays out of the movie, the
center remains clickable, clips play at their recorded duration, and separate muted,
microphone and system-audio takes contain the expected sound. Check a second take and
a remote stop. A locked desktop, exclusive fullscreen games and protected video can
produce blank frames or a capture error.

## Implementation Status

- [x] API design
- [x] Project structure
- [x] macOS ScreenCaptureKit implementation
- [ ] Windows recording and audio on a physical test machine
- [ ] Pause/resume functionality
- [ ] Multiple monitor selection

## Architecture

```
screen-capture/
├── src/
│   ├── lib.rs           # Public API, cross-platform types
│   ├── macos.rs         # ScreenCaptureKit + AVAssetWriter
│   └── windows/         # GDI, WASAPI, WIC and Media Foundation
├── examples/
│   ├── basic.rs         # Simple recording example
│   └── region.rs        # Region capture example
└── Cargo.toml
```

## License

MIT
