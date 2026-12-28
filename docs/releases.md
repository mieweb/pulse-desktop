# Pulse Desktop releases for Mac

The [Mac release workflow](../.github/workflows/mac-release.yml) builds separate Apple silicon
and Intel apps from the same sources. The final app includes the recorder, My Devices, Shared
Pulses and their helpers. An ordinary Tauri disk image omits the integration step.

## Prepare the release PR

1. Set the semantic version in [tauri.conf.json](../src-tauri/tauri.conf.json) and increment
   `bundle.macOS.bundleVersion`. Use a suffix such as `-beta.1` or `-rc.1` for a prerelease.
   The Tauri value controls the distributed app and the asset names. Keep
   `bundle.windows.wix.version` on the numeric part for compatibility with MSI builds.
2. Record the reviewed full commit of [Pulse](https://github.com/mieweb/pulse) in
   [pulse-revision](../scripts/release/pulse-revision). This pins the shared library and
   service. Both lockfiles in Pulse Desktop and the npm lockfile in Pulse must be committed.
3. Run `node --test scripts/release/config.test.mjs`. Pull requests build both Mac apps with
   ad hoc signatures and exercise a temporary library. The short-lived ZIPs are for testing
   only. Pull requests have read-only access and never use Apple secrets.

## Sign and distribute

Use a protected GitHub environment named `desktop-release` with approved reviewers and
deployment rules restricted to main and trusted release tags. Configure the Developer ID
Application credentials for the team named in the Tauri configuration. Store the base64
PKCS#12 file (including the private key) as `APPLE_CERTIFICATE_P12_BASE64` and its password
as `APPLE_CERTIFICATE_PASSWORD`. For the Apple notary service use a team API key and set `APPLE_API_KEY_ID`,
`APPLE_API_ISSUER_ID` and `APPLE_API_KEY_P8_BASE64`. Keep these values out of the repository,
artifacts and logs. A signing job imports them only on its disposable Mac runner.

Before the first release, configure a repository tag ruleset for `v*` that blocks updates
and deletions and limits creation to release maintainers. Keep the tag fixed throughout
review and publication so it continues to identify the signed source.

After merging, rehearse with **Actions → Mac release → Run workflow** on main. This tests
the ad hoc disk images without signing credentials. To prepare the release, push a matching
tag such as `v0.1.0-beta.1` at a commit on main. Only matching tags can sign or draft.
Release ZIPs remain available for 35 days while awaiting approval. Both signed images
must pass Apple notarization, ticket stapling, Gatekeeper checks and a read-only mount. A
separate job prepares a **draft** with release notes, both DMGs and `SHA256SUMS.txt`.
The job never publishes or overwrites an existing release. If a run stops during upload,
the job reports the existing draft URL on retry. Compare checksums and finish the upload
on that draft or remove only an abandoned draft before retrying. Never reuse a published tag.

Before publishing, download the matching image onto a clean Mac of each architecture,
verify it with `shasum -a 256 -c SHA256SUMS.txt` in the directory containing both images,
drag the app into Applications, and launch through Finder. Check the permission prompts,
record and play back two clips, link a test phone, check remote capture and reopen a shared
project. Confirm the older Pulse Nearby app is closed and the existing library is preserved.
Document untested hardware in the release notes. Publish only after reviewing the draft.

## Local rehearsal

On a Mac with the [build prerequisites](../README.md#build-and-run-on-mac), use a clean
sibling Pulse checkout at the pinned revision. Run the following from Pulse Desktop.

```sh
test "$(git -C ../pulse rev-parse HEAD)" = "$(cat scripts/release/pulse-revision)"
npm ci
npm ci --prefix ../pulse
npm run build:mac -- ../pulse
node scripts/check-mac.mjs ../pulse
node scripts/release/mac.mjs --stage
```

Use the same `CARGO_TARGET_DIR` for every command if overriding `target`. The signed image in `target/staging` has no notary ticket. To prepare a distributable
image, store an Apple profile with `xcrun notarytool store-credentials`, then run
`NOTARY_PROFILE=your-profile node scripts/release/mac.mjs --notarize`. Only the successful
notarized path writes to `target/release-assets`. To package a separately built app from
the same reviewed revision, append its CPU (`arm64` or `x64`) and path to the app. The
packager checks the version, identifier, executable, Swift library and each helper before
signing a copy. It leaves the original app and personal library alone.
