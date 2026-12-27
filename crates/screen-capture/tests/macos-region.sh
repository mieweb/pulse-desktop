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
# Check presentation order on the original variable-rate stream. Preserve
# its time base when dumping raw frames to avoid rounding two frames to one tick.
timing = json.loads(subprocess.check_output(
    ["ffprobe", "-v", "error", "-show_frames", "-show_entries", "frame=best_effort_timestamp",
     "-of", "json", path]
))
times = [f["best_effort_timestamp"] for f in timing["frames"]]
assert all(a < b for a,b in zip(times, times[1:])), times
w, h = streams[0]["width"], streams[0]["height"]
assert w * 16 == h * 9 and abs(float(streams[0]["duration"]) - float(held)) < 0.06, streams
def decode(filename):
    return subprocess.check_output(
        ["ffmpeg", "-v", "error", "-i", filename, "-fps_mode", "passthrough", "-enc_time_base", "1:60000", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"]
    )

def check_crop(pixels, width, height, moved):
    assert len(pixels) == width * height * 3, len(pixels)
    # Blue is the out-of-frame guard on all four sides. Inspect every pixel,
    # including the edges. Allow chroma mixing across the red/green transition.
    for y in range(height):
        for x in range(width):
            offset = 3 * (y * width + x)
            r, g, b = pixels[offset:offset + 3]
            assert max(r, g) > b + 40, (moved, x, y, r, g, b)
            if abs(y - height // 2) > 2:
                red = (y < height // 2) != moved
                assert (r > g + 60 if red else g > r + 60), (moved, x, y, r, g, b)
    print(f"Verified {width}x{height} crop {'after' if moved else 'before'} the pan")

frames = decode(path)
size = w * h * 3
assert len(frames) >= 2 * size and len(frames) % size == 0
check_crop(frames[:size], w, h, False)
check_crop(frames[-size:], w, h, True)

# The blue gap crosses the middle scanline as the frame pans. Require
# intermediate crops in the encoded movie, not just the two endpoints.
positions = set()
for i in range(0, len(frames), size):
    line = frames[i + (h // 2) * w * 3:i + (h // 2 + 1) * w * 3]
    blue = [x for x in range(w) if line[x * 3 + 2] > max(line[x * 3:x * 3 + 2]) + 50]
    if blue and len(blue) < w // 4:
        positions.add(round(sum(blue) / len(blue) * 9 / w))
assert len(positions) >= 3, positions
print(f"Verified {len(positions)} intermediate crop positions in the movie")
before, during = [Path(path).with_name(name) for name in ("before.jpg", "during.jpg")]
if before.exists() or during.exists():
    for image in (before, during):
        assert 0 < image.stat().st_size < 256 * 1024 and image.read_bytes().startswith(b"\xff\xd8"), image
        check_crop(decode(image), 270, 480, image == during)
else:
    print("No JPEG preview on macOS before 14")
print(f"Passed {w}x{h} H.264, live pan in one {held}s take, silent audio path")
PY
