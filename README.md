# Pulse Desktop

Pulse Desktop records a display or a selected region as H.264 MP4 on Mac and Windows. Choose a project and hold
the red shutter or `Cmd+Shift+R`. Release to save the clip in `~/Movies/PushToHold/<project>`.
A linked phone or tablet can preview and record the selected area from [Pulse](https://github.com/mieweb/pulse).
On Windows, use `Ctrl+Shift+R`. Recordings go to Videos in the PushToHold project folder.
See [Windows recording, linking and installation](docs/windows/README.md).

## My Devices on Mac

Use the [unified build](#build-and-run-on-mac) on macOS 14 or later and a matching native
Pulse app on the same private IPv4 subnet. Quit the old Pulse Nearby app first.

1. Choose **My Devices → Show this Mac** in the recorder sidebar. On the phone or tablet,
   choose **+ → Browse devices → Link device → Find device**. Select your Mac, compare
   the six digits and choose **Codes match** on both. If your devices have already introduced
   the Mac to each other, skip this step.
2. In Pulse Desktop, choose **Full screen → Portrait** to draw a 9:16 frame and allow
   Screen Recording. In a phone project,
   choose **+ → Mac display**. You can also select the Mac under **Browse devices** or open
   **New project → Desktop remote**. Choose a Mac if several options are available.
3. Check the preview, then hold and release the shutter or tap **Start recording** and
   **Stop recording**. The Mac keeps the original. The clip goes at the insertion point.

Link only devices you own. Every linked phone or tablet can use the selected frame and audio.
Opening the remote requests a preview. Recording requires a shutter press. Only one device
controls the recorder at a time. Click **Live on linked device → My Devices** or use the
sidebar to turn off **Remote recording** for that device. **Unlink** ends its personal access.
If you paired the same phone separately by QR, use **Forget iPhone** to revoke that pairing too.

Confirmed devices reconnect when Pulse Desktop opens. The service stores personal links in
`~/Library/Application Support/Pulse Nearby/Devices.json`. The recorder issues a fresh token
over the selected device link and keeps separate Keychain records for pending transfers.
The listener prefers the link’s Wi-Fi or Ethernet interface. A direct peer connection alone
does not provide the private IPv4 subnet required by the recorder.

[Before](docs/my-devices/before.png) and [after](docs/my-devices/after.png) show the 968 × 660
recorder in WebKit with simulated native responses. The [My Devices panel](docs/my-devices/devices.png)
is an offscreen render of the SwiftUI view with sample devices.

## Shared Pulses on Mac

On macOS 14 or later, the unified build opens the shared editor in its own window inside
Pulse Desktop. Quit the old Pulse Nearby app before opening **Shared Pulses**. Both use the
same library in `~/Library/Application Support/Pulse Nearby`. Keep that directory, including
`Access`, even after retiring the old app. Recorder projects stay in their original folders.

1. Choose **Shared Pulses** in the recorder sidebar. Choose a saved project, or click
   **Join a Pulse** and paste a private editor or Mac host invitation from Pulse on your
   phone. Leave Pulse Desktop open to host authorized collaborators.
2. To share a completed recording, use the people icon beside its Play button. If you just
   undid a removal, Pulse waits for the timeline to save before opening the editor. Select the
   destination in the shared editor, choose **Add to Pulse…**, then check the recording,
   project and owner before confirming **Add Recording**. Cancel to keep the clip local.
3. The shared project gets a copy of the complete recording. Removing a beat cannot recall
   copies other editors received. Editing a shared beat leaves the recorder original intact.

Desktop remote pairing grants recording access independently of project invitations.
Browsing a desktop draft library and automatic project mirroring remain future work.
The [recorder before](docs/shared-pulses/recorder-before.png) and
[recorder with Shared Pulses](docs/shared-pulses/recorder-after.png) show a 968 × 660 WebKit
fixture with sample projects and simulated native responses.

## Build and run on Mac

For signed disk images and the GitHub release draft, see [Mac releases](docs/releases.md).

Install Xcode Command Line Tools, Node 24 with npm, Deno 2, and stable Rust. The production build
uses the Xcode macOS SDK and the native ScreenCaptureKit and AVFoundation frameworks. The packaged
Mac app uses the Developer ID Application identity for team `X5873NL7XM` in
[`src-tauri/tauri.conf.json`](src-tauri/tauri.conf.json). The signing certificate and private key
must be available in the build machine’s keychain. Check out [Pulse](https://github.com/mieweb/pulse)
alongside this repository at a revision with `scripts/nearby-mac/Devices.swift`. Use
the official Node 24 distribution with its license file. Run from the desktop workspace root,
substituting the other checkout’s path for `../pulse` if needed.

```bash
npm ci
(cd ../pulse && npm ci)
npm run build:mac -- ../pulse
app="target/release/bundle/macos/Pulse Desktop.app"
node scripts/check-mac.mjs ../pulse "$app"
codesign --verify --strict --verbose=2 "$app"
codesign -d -r- "$app"
open "$app"
```

The [packager](scripts/build-mac.mjs) builds the recorder and signs the SwiftUI library,
collaboration service and native helpers. On macOS 14 or later, Pulse Desktop loads the
library at launch. The service starts when there is a saved device record or you open
My Devices or Shared Pulses.
The [bundle check](scripts/check-mac.mjs) verifies the identities, helper signatures and
module entry points, then imports synthetic media and reopens a temporary library. The
standalone Tauri development command and ordinary Tauri build still work for recorder-only
development. The recording interface remains available on macOS 12.3 and 13.

The designated requirement should include `com.horner.pulse-desktop` and the signing team.
Keeping these stable lets macOS recognize the same app after a rebuild. A local signed build
still needs separate notarization before public distribution.

For development without the release certificate, use `npm run tauri -- dev`. To test a packaged
app with another certificate, run `security find-identity -v -p codesigning` and pass a consistent
local identity to the build. Changing identities can require fresh consent.

```bash
APPLE_SIGNING_IDENTITY="Apple Development: Your Name (ID)" npm run build:mac -- ../pulse
```

The built app targets macOS 12.3 or later. The root `Cargo.lock` pins the native Tauri packages to
versions compatible with the JavaScript lockfile. Keep both lockfiles when building a fresh checkout
or rebuilding locally. For a development window use `npm run tauri -- dev`. For native unit and
documentation tests run `cargo test --workspace --locked` from the same directory.

To exercise native capture on a logged-in Mac with an awake display, run
`crates/screen-capture/tests/macos-region.sh` from a terminal with screen recording permission.
This check uses Xcode, Python 3, FFmpeg and ffprobe. It records a generated color pattern, decodes
the resulting MP4 and checks the initial, intermediate and final crops of a single pan,
the frame proportions and the duration. On macOS 14 and later it checks the 270 × 480 preview
before and during recording. All capture in the check is restricted to the test window.

For checks without screen access, run `bash crates/screen-capture/tests/macos-preview.sh`.
It checks the crop, stream updates, rejected moves and timeouts. The [frame geometry
test](src-tauri/tests/macos-frame.m) covers display coordinates, grip placement, edge clamping,
keyboard shortcuts and the grip's accessibility actions.
Run the compile command at the top of that file and run the resulting executable.

Run `crates/screen-capture/tests/macos-microphone.sh` with the same tools to check audio sample
timing, synchronization and decoded AAC tone quality. On macOS 13 and later it also exercises
the ScreenCaptureKit audio callback with separate left and right tones. These tests use generated
audio and need no capture permissions.

## Record on the Mac

Choose **New project** or select an existing project in the sidebar. The capture bar shows the
current frame and audio source. Open **Full screen** to select a portrait, landscape or freeform area.
Drag within an existing frame to move it, draw a new one to resize, or press Escape to cancel.
The size shown is in display points. The saved file uses the display's pixel scale.

### Pan while recording

1. Choose a frame smaller than the display. The blue outline shows what you will record.
   Drag **Drag to pan** or an outside edge to position it. Click through the center to use
   the application underneath.
2. Click **Start hands-free** beneath the shutter. Once the frame turns red, drag the grip
   or border to pan while you speak. You can switch apps while recording. Click **Stop and save**
   in Pulse Desktop to finish. You can also hold **⌘⇧R** and release to save.
3. For an iPhone-controlled take, choose **9:16**, hold the shutter on the phone and drag
   on the Mac. The phone preview follows the selected area. Moving the frame can expose
   different content to a paired phone, even while it is previewing before a take.

With Pulse Desktop in front, choose **Capture → Pan Left**, **Pan Right**, **Pan Up** or
**Pan Down**, or press **⌥⌘** with an arrow key. Each step moves the frame 16 display
points, stopping at the display edge. With VoiceOver, open the **Capture frame** handle's
Actions menu for the same commands. These controls work before and during recording.

The frame stays on the same display and keeps its size throughout the take. The last
accepted position becomes the next starting point. Choose **Use full screen** to remove the
outline when the remote is inactive. Pulse excludes its own windows, including the frame
and grip, from recordings and phone previews.

<img src="docs/live-pan/capture-frame.png" width="490" alt="The Drag to pan handle above the blue ready frame and red recording frame">

These native frame samples use plain test backgrounds. The [previous shutter](docs/live-pan/before.png),
[ready state](docs/live-pan/ready.png) and [recording controls](docs/live-pan/recording.png)
use sample projects and simulated WebKit responses.

### Audio

Use **Mic on** or **Mic off** to toggle recording audio. The adjacent arrow opens
**Audio settings**. Choose an **Audio source** for this session.

- **Default microphone** follows the Mac input at the start of each take. You can choose a
  specific microphone without changing your Mac’s default. Reconnect a missing microphone or
  choose another input. Pulse requests 48 kHz mono, 16-bit PCM from AVFoundation.
- **Mac system audio** on macOS 13 or later captures sound from other apps across the Mac,
  including apps outside the selected region. It excludes Pulse Desktop and leaves the
  microphone off. **System on** and **System off** toggle the selected source.
  This choice applies to local and paired recordings until you switch sources or quit.
  After restarting Pulse, the default microphone is selected again.

If Pulse needs permission, click **Open System Settings** in the notice. Enable **pulse-desktop.app**
in **Privacy & Security → Screen & System Audio Recording**, then reopen Pulse and check the frame.
Older macOS versions call this pane **Screen Recording**. If Pulse is missing from the list, open the
capture area control in Pulse and choose **Check screen recording access** to request permission.
A development process and the app launched from Finder can have different permissions.

If migrating from an ad-hoc build and the switch stays on while access fails, quit Pulse and
verify the new signature first. To remove the stale Screen Recording entry for Pulse alone, run
`tccutil reset ScreenCapture com.horner.pulse-desktop` once. Reopen the signed app, choose
**Check screen recording access**, and approve it in macOS. Skip this reset on routine updates.

<img src="docs/screen-recording-access.png" width="482" alt="Screen recording permission notice with the Open System Settings button">

## Capture from an iPhone

A [linked device](#my-devices-on-mac) can record immediately after you select a frame.
The original QR flow also works independently.

### Pair by QR

1. Open a project, move the Mac window to the display you want to capture and choose **Pair iPhone**.
   Use **Choose 9:16 frame** to draw the capture area.
2. Select the Wi-Fi or Ethernet interface and choose **Show QR code**. In the desired copy of
   Pulse Cam, open **New project → Desktop remote → Scan Mac QR code**. Scan within two minutes,
   tap **Pair with Mac** and choose **Approve iPhone** on the Mac. Both devices must be on
   the same directly connected private IPv4 subnet.
3. In a project on the paired iPhone, tap **+ → Mac display**. Check the selected frame in the
   preview. Hold the shutter and release to add the recording to the project. The Mac audio
   setting applies unless you choose the iPhone microphone. In that mode the Mac saves a silent
   video and the iPhone adds your voice to the project copy. Pulse excludes its own Mac windows.
4. Use **Stop take** on the Mac if needed. Closing Desktop remote on the phone keeps the pairing.
   Once the phone stops checking in, the local shutter and shortcut are available again.
5. Reopen **Desktop remote** to reconnect automatically after either app restarts. Choose a 9:16
   frame if needed. A pending transfer can be retried while its original video remains in place.

### Live preview

With macOS 14 or later and Screen Recording access, the approved phone can request a preview of
the selected 9:16 frame before and during a take. **Live on iPhone** indicates recent preview
activity. Click it and choose **Pause remote** to stop sharing. During a take, choose **Stop take**
first. Preview frames are silent, low-resolution JPEGs generated on demand and kept in memory.
The Mac sends the full MP4 separately when you finish recording. Earlier macOS versions can
record without a preview.

### Remembering an iPhone paired by QR

After approval, Pulse Desktop remembers one iPhone. The Mac Keychain holds the TLS identity,
a hash of the phone token, the selected network and the pending transfer record. Pulse Cam
keeps its token and the certificate fingerprint in the iPhone Keychain. While enabled, Pulse
Desktop listens on the selected interface when the app is open and advertises a local
`_pulsecam-ptt._tcp` service. Pulse Cam can find a changed address or port using Bonjour and
checks the saved certificate before authenticating. A connection never starts a recording by itself.

Open **iPhone remote** or **iPhone paired** to **Pause remote** without losing the pairing.
Use **Resume remote** to re-enable it or change networks. Choose **Forget iPhone** to revoke
access, or **Forget Mac** on the connected phone. When forgetting offline, remove the pairing
on both devices. Temporary pairings from previous builds require one new scan.

## Review clips

The sidebar and clip list show thumbnails, counts and total duration. Use the play button to open a
clip in the system player. Select a clip name to edit its label. Removing a clip hides it from the
project and leaves the source file in place. Drag to reorder, or focus a row and use the arrow keys
with Command. Undo with `Cmd+Z` and redo with `Cmd+Shift+Z`. History belongs to the open timeline
and resets when the timeline reloads. The Mac still stores local media and `timeline.json`. It does
not yet open or synchronize the phone's editable `.pulse` document.

## Check for desktop updates

Choose the download icon beside **Pulse** to check [GitHub Releases](https://github.com/mieweb/pulse-desktop/releases).
Select **Release notes** to review changes or **Download update** to open the matching installer
in your browser. Finish any recording and quit Pulse before you install. On Mac, open the disk
image and drag Pulse Desktop to Applications. On Windows, run the setup program.

**Check automatically** is off by default. Turn it on to check at launch and once a day while
the app is open. A red dot on the download icon indicates a new version. Pulse saves the preference
on this computer. Each check requests public release details from GitHub, which receives your IP
address and normal browser headers. Pulse compares versions locally. The request carries no clips,
project names, device IDs or GitHub credentials. Installation always requires your action.

Pulse checks the 100 most recent releases for a newer version with an uploaded installer for
the app’s build target. Stable builds skip prereleases. Beta and release candidate builds also
offer newer previews. If the build target is unknown, use **View releases** to choose manually.

Run `node --test scripts/updates.test.mjs` with Node 24 to check version ordering, target matching
and download URLs. [Before](docs/updates/before.png), [notification](docs/updates/badge.png),
[Apple silicon](docs/updates/mac.png) and [Windows x64](docs/updates/windows.png) show the
production frontend with fixture data in WebKit and Chromium. Native installer execution and
assistive technology checks remain separate release tests.

## App artwork

The macOS icon in `src-tauri/icons/icon.icns` uses the iPhone app's `assets/expo.icon` layers,
compiled with Xcode for macOS. The Windows and PNG variants use Pulse Cam's mobile PNG artwork.
When the phone artwork changes, regenerate the desktop icons from the same sources, then check the
packaged app icon in Finder and the Dock.

## Development

### Recommended IDE Setup

- [VS Code](https://code.visualstudio.com/) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)
