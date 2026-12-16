#!/bin/bash
# Synthetic output only. Does not request screen or microphone access.
set -euo pipefail
cd "$(dirname "$0")"
fixture=$(mktemp -d)
trap 'rm -r "$fixture"' EXIT
xcrun clang -fobjc-arc -mmacosx-version-min=12.3 macos-preview.m \
    -framework AppKit -framework AVFoundation -framework CoreGraphics -framework Foundation \
    -framework CoreVideo -framework ScreenCaptureKit -framework CoreMedia -o "$fixture/test"
"$fixture/test"
