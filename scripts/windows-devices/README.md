# My Devices on Windows

In Pulse Desktop, select **My Devices → Show this PC**. On the same private IPv4 Wi-Fi
or Ethernet network, open **+ → Browse devices → Link device → Find device** in Pulse.
Compare the six digits on both screens. Confirm only your own devices. If Windows asks
about firewall access, allow Pulse and its bundled Node service on the trusted private
network you intend to use.

Choose a project and a 9:16 frame on the PC. From an open project on the phone, select
**+ → Mac display**. The current mobile clients use the same label for every linked
desktop. Opening the remote previews the frame. Press the shutter to record it.
**My Devices → Remote recording** turns that device's access off or back on.
**Unlink** removes the link and its pending transfer credentials. The PC keeps the
original video. The Mac QR pairing and Shared Pulses editor are separate Mac features.

## Packaging and trust

The [Windows workflow](../../.github/workflows/windows.yml) pins the mobile checkout.
Use that revision when reproducing a release. From the desktop root with the official
Windows Node 24 distribution and the Pulse checkout next to this repository, run

```sh
npm ci --prefix ../pulse
npm ci --prefix scripts/windows-devices
node scripts/windows-devices/build.mjs ../pulse
node --test scripts/windows-devices/service.test.mjs
```

Build the helper before running the Windows desktop Rust tests. They start the bundled
service with the same private pipes and restricted environment as the installed app,
then open a temporary profile and wait for a successful initial state.

The Tauri Windows bundle includes the generated helper, Node and third-party notices.
The helper reuses Pulse's DeviceLinks, introduction and display access state machines.
Discovery advertises a short-lived offer. Both clients must approve the same code and
complete the authenticated enrollment before the private channel can request a display
grant. Losing that channel closes the listener. No invitation, channel secret, service
key or remote grant enters the webview.

Keep the **My Devices** directory under the user's local app data private. Windows
Data Protection API protects the key for the encrypted link file and each pending
recording credential separately. Another Windows account cannot restore those links
from a copied file alone. A second running instance cannot write the link store.
If the files cannot be read, check the Windows account and storage before changing
anything. Preserve the directory and the original videos during recovery.

## Verification

See the [Windows layout fixtures](../../docs/windows/README.md#layout-evidence) for the
recorder, six-digit confirmation and remote access controls.

For a transport compatibility check on a Mac with Swift, Node 24, the two npm installs
above and local network permission, substitute a private LAN interface for `en0`.

```sh
node scripts/windows-devices/build.mjs ../pulse --test
node --test scripts/windows-devices/service.test.mjs
node scripts/windows-devices/check-apple.mjs ../pulse en0
```

This runs the Windows JavaScript service with a temporary library against the mobile
Swift Nearby implementation on the same computer. It checks consent and cancellation,
authenticated connections in both directions, a synthetic recording grant, trusted
introduction, pause across restart, network loss, reconnection and durable unlink.
The test never opens a real recorder. Check discovery, screen and audio capture,
transfer, access revocation and reconnect with the installed app and a physical phone
before public release. Native Windows screen reader behavior remains unverified.
