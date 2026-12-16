#!/bin/bash
# Run on macOS with Xcode, Python 3, ffmpeg and ffprobe.
# No camera, microphone or screen recording permissions needed.
set -euo pipefail
cd "$(dirname "$0")"
fixture=$(mktemp -d)
trap 'rm -r "$fixture"' EXIT
xcrun clang -fobjc-arc -I../src/macos macos-microphone.m \
    -framework AppKit -framework AVFoundation -framework CoreGraphics -framework Foundation \
    -framework CoreVideo -framework ScreenCaptureKit -framework CoreMedia -o "$fixture/test"
python3 - "$fixture" <<'PY'
import array
import cmath
import json
import math
from pathlib import Path
import subprocess
import sys

root = Path(sys.argv[1])
failed = False
# 100 ms at 48 kHz. Measure tone energy in several windows to catch bursts of static.
basis = [cmath.exp(-2j * math.pi * 997 * i / 48000) for i in range(4800)]
for rate, bits, start in [(48000, 16, 0), (48000, 24, 0), (44100, 32, 0.05)]:
    path = root / f"{bits}.mp4"
    print(f"{rate} Hz, {bits}-bit input", flush=True)
    result = subprocess.run([root / "test", path, str(rate), str(bits)], timeout=20)
    if result.returncode == 3:
        failed = True  # The writer finished. Still check the decoded audio.
    else:
        result.check_returncode()
    stream, = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-show_streams", "-of", "json", path
    ]))["streams"]
    assert (stream["codec_name"], stream["sample_rate"], stream["channels"]) == ("aac", "48000", 1), stream
    assert abs(float(stream["start_time"]) - start) < 0.002, stream
    samples = array.array("f", subprocess.check_output([
        "ffmpeg", "-v", "error", "-i", path, "-map", "0:a:0", "-f", "f32le", "-"
    ]))
    # Allow one AAC frame of encoder padding at either end.
    assert abs(len(samples) - 48000) <= 2048, len(samples)
    fractions = []
    for start_sample in range(4800, 43200, 4800):
        window = samples[start_sample:start_sample + len(basis)]
        energy = sum(x*x for x in window)
        rms = math.sqrt(energy / len(window))
        assert 0.15 < rms < 0.5, (bits, start_sample, rms)
        projection = sum(x*z for x, z in zip(window, basis))
        fractions.append(2 * abs(projection)**2 / (len(window) * energy))
    print(f"Decoded {len(samples)} samples, minimum 997 Hz tone energy {min(fractions):.2%}", flush=True)
    assert min(fractions) > 0.98, fractions
if failed:
    sys.exit("Microphone timing or append checks failed")
PY
