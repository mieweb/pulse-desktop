# Pulse Desktop for Windows

This is a preview for Windows x64 with the Media Foundation codecs and WebView2 installed.
Use the primary display. Pulse records the desktop, including any visible sensitive information
inside the selected frame. Keep the Windows session unlocked during recording.

1. Choose a project. Hold the shutter or **Ctrl+Shift+R**, then release to save a separate MP4
   under **Videos → PushToHold**. Repeat to add more clips. Releasing before capture
   starts cancels the take without adding a clip.
2. Open **Full screen** to select a portrait, landscape or custom frame. Drag the border or
   grip to move it. With Pulse focused, use **Ctrl+Alt** and an arrow key. The blue outline
   turns red during recording. Close any open settings dialog before using the keyboard
   shortcut. For a selected area, use **Start hands-free** to pan with the mouse, then
   choose **Stop and save**. For the full screen, hold the shutter or use the shortcut.
   Choose a different size between takes. If a very narrow frame would scale below 16
   pixels on either side, choose a wider or taller area.
3. In **Audio settings**, choose a microphone, system audio or mute. System audio can include
   apps outside the selected region. Enable Windows microphone access if prompted.
4. [Link a phone or tablet](../../scripts/windows-devices/README.md) in **My Devices**.
   Choose a 9:16 frame to preview or record remotely. Current phones call this **Mac display**
   even for a linked PC. The separate QR pairing and Shared Pulses editor remain Mac-only.

If the microphone or encoder stops, Pulse ends the take and reports the problem. Check
the selected device before recording again. The project reads the duration of newly
discovered clips from the movie metadata, with a size estimate only when the duration
is unavailable. Existing timeline entries keep their saved durations.

## Build and test

Install Visual Studio C++ Build Tools with a Windows SDK, stable Rust for x64 MSVC, the official
Windows Node 24 distribution, Deno 2 and PowerShell 7. Check out the Pulse revision pinned in
[the workflow](../../.github/workflows/windows.yml) beside Pulse Desktop. Run from the desktop root.

```powershell
npm ci
npm ci --prefix ../pulse
npm ci --prefix scripts/windows-devices
node scripts/windows-devices/build.mjs ../pulse
node --test scripts/windows-devices/service.test.mjs
npm run build
cargo test --locked --release --workspace
./scripts/build-windows.ps1 -TestBuild
```

The CI job installs the test package on a disposable Windows runner and checks the bundled
service and app window. Unsigned test installers stay in `target/windows-test`. For release,
run `./scripts/build-windows.ps1` on a Windows signing host. Specify the current user's
Authenticode certificate via `WINDOWS_CERTIFICATE_THUMBPRINT` and your provider's RFC 3161
endpoint via `WINDOWS_TIMESTAMP_URL`. The key stays with the signing provider. The script
checks both the application and NSIS signatures, publisher and timestamps before copying the
installer and checksum to `target/release-assets`. Attach only the signed pair to the GitHub
draft for that same version and source revision. Verify both signatures on a clean PC and run
the [live capture checks](../../crates/screen-capture/README.md) before publishing.

## Layout evidence

Chromium with a simulated Windows platform and project, 968 × 660. The controls were tested
by accessible name, including keyboard hold and release, hands-free Start and Stop, confirming
a link, pausing access and cancelling unlink. These checks used synthetic devices. Live
recording, hardware audio, native assistive technology and cross-device use require a PC.

| Previous recorder                        | Windows recorder                                      |
| ---------------------------------------- | ----------------------------------------------------- |
| ![Disabled shutter](recorder-before.png) | ![Windows shutter and My Devices](recorder-after.png) |

| Link confirmation                           | Linked device                               |
| ------------------------------------------- | ------------------------------------------- |
| ![Compare the six digits](compare-code.png) | ![Remote recording control](my-devices.png) |
