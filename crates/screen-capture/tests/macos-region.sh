#!/bin/bash
# Run on a logged-in Mac with Xcode, Python 3, ffmpeg/ffprobe and screen capture access.
set -euo pipefail
cd "$(dirname "$0")"
fixture=$(mktemp -d)
trap 'rm -r "$fixture"' EXIT
xcrun clang -fobjc-arc -I../src/macos macos-region.m ../src/macos/SCRecorder.m \
    -framework AppKit -framework AVFoundation -framework CoreGraphics -framework Foundation \
    -framework CoreVideo -framework ScreenCaptureKit -framework CoreMedia -o "$fixture/pattern"
duration=$("$fixture/pattern" "$fixture/take.mp4" "$fixture/before.jpg" "$fixture/during.jpg")
python3 - "$fixture/take.mp4" "$duration" <<'PY'
from pathlib import Path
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
def check_crop(filename, width, height):
    pixels = subprocess.check_output(
        ["ffmpeg", "-v", "error", "-i", filename, "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"]
    )
    assert len(pixels) == width * height * 3, (filename, len(pixels))
    # Blue is the out-of-frame guard on all four sides. Inspect every pixel,
    # including the edges. Allow chroma mixing across the red/green transition.
    for y in range(height):
        for x in range(width):
            offset = 3 * (y * width + x)
            r, g, b = pixels[offset:offset + 3]
            assert max(r, g) > b + 40, (filename, x, y, r, g, b)
            if abs(y - height // 2) > 2:
                assert (r > g + 60 if y < height // 2 else g > r + 60), (filename, x, y, r, g, b)
    print(f"Verified {width}x{height} offset crop in {Path(filename).name}")

check_crop(path, w, h)
before, during = [Path(path).with_name(name) for name in ("before.jpg", "during.jpg")]
if before.exists() or during.exists():
    for image in (before, during):
        assert 0 < image.stat().st_size < 256 * 1024 and image.read_bytes().startswith(b"\xff\xd8")
        check_crop(image, 270, 480)
else:
    print("No JPEG preview on macOS before 14")
print(f"Passed {w}x{h} H.264, static duration {held}s, silent audio path")
PY
