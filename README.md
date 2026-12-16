# Pulse Desktop

Pulse Desktop captures a Mac display or a selected region as H.264 MP4. Choose a project and hold
the red shutter or `Cmd+Shift+R`. Release to save the clip in `~/Movies/PushToHold/<project>`.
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

## Record on the Mac

Choose **New project** or select an existing project in the sidebar. The capture bar shows the
current frame and microphone. Open **Full screen** to select a portrait, landscape or freeform area.
Drag within an existing frame to move it, draw a new one to resize, or press Escape to cancel.
The size shown is in display points. The saved file uses the display's pixel scale.
Use **Mic on** or **Mic off** to toggle audio and the adjacent arrow to select an input.

If Pulse needs permission, click **Open System Settings** in the notice. Enable **pulse-desktop.app**
in **Privacy & Security → Screen & System Audio Recording**, then reopen Pulse and check the frame.
Older macOS versions call this pane **Screen Recording**. If Pulse is missing from the list, open the
capture area control in Pulse and choose **Check screen recording access** to request permission.
A development process and the app launched from Finder can have different permissions.

<img src="docs/screen-recording-access.png" width="482" alt="Screen recording permission notice with the Open System Settings button">

## Capture from an iPhone

1. Open a project, move the Mac window to the display you want to capture and choose **Pair iPhone**.
   Use **Choose 9:16 frame** to draw the capture area.
2. Select the Wi-Fi or Ethernet interface and choose **Show QR code**. This opens the local listener.
   Scan the code with iPhone Camera and approve the request on the Mac. Both devices need to be on
   the same directly connected subnet.
3. Hold the shutter in Pulse Cam and release to finish a take. The Mac microphone setting applies
   unless you choose iPhone narration in Pulse Cam. The recorder excludes Pulse's own windows.
4. Use **Stop take** on the Mac if needed. Open **iPhone paired** to reframe or disconnect.
   Closing the sheet keeps the session active. Disconnecting restores the Mac shutter and shortcut.

## Review clips

The sidebar and clip list show thumbnails, counts and total duration. Use the play button to open a
clip in the system player. Select a clip name to edit its label. Removing a clip hides it from the
project and leaves the source file in place. Drag to reorder, or focus a row and use the arrow keys
with Command. Undo with `Cmd+Z` and redo with `Cmd+Shift+Z`. History belongs to the open timeline
and resets when the timeline reloads. The Mac still stores local media and `timeline.json`. It does
not yet open or synchronize the phone's editable `.pulse` document.

## App artwork

The macOS icon in `src-tauri/icons/icon.icns` uses the iPhone app's `assets/expo.icon` layers,
compiled with Xcode for macOS. The Windows and PNG variants use Pulse Cam's mobile PNG artwork.
When the phone artwork changes, regenerate the desktop icons from the same sources, then check the
packaged app icon in Finder and the Dock.

## Development

### Recommended IDE Setup

- [VS Code](https://code.visualstudio.com/) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)
