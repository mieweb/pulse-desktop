#!/bin/bash
# Run on a logged-in Mac with Xcode, Python 3, ffmpeg/ffprobe and screen capture access.
set -euo pipefail
cd "$(dirname "$0")"
fixture=$(mktemp -d)
trap 'rm -r "$fixture"' EXIT
xcrun clang -fobjc-arc -I../src/macos macos-region.m ../src/macos/SCRecorder.m \
    -framework AppKit -framework AVFoundation -framework CoreGraphics -framework Foundation \
    -framework CoreVideo -framework ScreenCaptureKit -framework CoreMedia -o "$fixture/pattern"
duration=$("$fixture/pattern" "$fixture/take.mp4")
python3 - "$fixture/take.mp4" "$duration" <<'PY'
import json
import subprocess
import sys

path, held = sys.argv[1:]
streams = json.loads(subprocess.check_output(
    ["ffprobe", "-v", "error", "-show_streams", "-of", "json", path]
))["streams"]
assert len(streams) == 1 and streams[0]["codec_name"] == "h264", streams
w, h = streams[0]["width"], streams[0]["height"]
assert w * 16 == h * 9 and abs(float(streams[0]["duration"]) - float(held)) < 0.06, streams
pixels = subprocess.check_output(
    ["ffmpeg", "-v", "error", "-i", path, "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"]
)
for y in [h // 12, h // 4, 11 * h // 12]:
    for x in [w // 12, w // 2, 11 * w // 12]:
        offset = 3 * (y * w + x)
        r, g, b = pixels[offset:offset + 3]
        expected = r > max(g, b) + 75 if y < h // 2 else g > max(r, b) + 75
        assert expected, (x, y, r, g, b)
print(f"Passed: {w}x{h} H.264, offset crop, static duration {held}s, silent audio path")
PY
