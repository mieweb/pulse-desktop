# Pulse Desktop

Pulse Desktop captures a Mac display or a selected region as H.264 MP4. Choose a project, hold
`Cmd+Shift+R` to record, and release to save the clip in `~/Movies/PushToHold/<project>`.
The iPhone remote proof of concept works with the companion build of [Pulse Cam](https://github.com/mieweb/pulse).
The Windows capture backend is still a stub.

## Build and run on Mac

Install Xcode Command Line Tools, Node 24 with npm, Deno 2, and stable Rust. The production build
uses the Xcode macOS SDK and the native ScreenCaptureKit and AVFoundation frameworks. From the
workspace root run

```bash
npm ci
npm run tauri -- build --bundles app
open target/release/bundle/macos/pulse-desktop.app
```

The built app targets macOS 12.3 or later. The root `Cargo.lock` pins the native Tauri packages to
versions compatible with the JavaScript lockfile. Keep both lockfiles when building a fresh checkout
or rebuilding locally. For a development window use `npm run tauri -- dev`. For native unit and
documentation tests run `cargo test --workspace --locked` from the same directory.

To exercise native capture on a logged-in Mac with an awake display, run
`crates/screen-capture/tests/macos-region.sh` from a terminal with screen recording permission.
This check uses Xcode, Python 3, FFmpeg and ffprobe. It records a generated color pattern, decodes
the resulting MP4, and checks the off-center crop, frame proportions and duration of a static take.

## Capture from an iPhone

1. Open a desktop project. Move the main window onto the display you want to record, then choose
   **Choose 9:16 frame**. Drag to frame the content. The packaged app opens the selector from its
   bundled files and converts the rectangle from display points into Retina pixels.
2. Use **Check screen recording access** to request permission. If macOS directs you to System
   Settings, enable Pulse Desktop under **Privacy & Security → Screen & System Audio Recording**
   (called **Screen Recording** on earlier releases), then quit and reopen the app.
3. Select the physical Wi-Fi or Ethernet interface, show its pairing code, and scan the QR on the
   iPhone. Approve the phone on the Mac. Keep both devices on the same directly connected subnet.
4. Hold the phone's shutter to record, then release to finish a take. The Mac requests microphone
   access when a take uses its microphone. For a silent desktop take, turn the microphone off.
   Reposition the frame between takes. The recorder excludes its own app windows.

### Timeline Features
- **Drag-drop reordering** - Click and hold any clip, drag to new position (blue pulsing line shows where it will drop)
- **Keyboard navigation** - Use arrow keys to navigate, Cmd+Arrow to reorder
- **Edit labels** - Click on any clip filename to rename
- **Undo/Redo** - Cmd+Z / Cmd+Shift+Z for timeline changes

## Development

### Recommended IDE Setup

- [VS Code](https://code.visualstudio.com/) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)
