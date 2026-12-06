# Android AAudio tone probe

`aaudio-tone.c` writes three seconds of 440 Hz, signed 16-bit stereo PCM at
48 kHz. It fails if the stream uses another format or cannot consume the frames
within ten seconds. The guest timeout bounds stream opening and startup.
The outer timeout bounds ADB. Check captured PCM and physical speaker
output separately.

Build with NDK r28c in a rootless build container, with this directory mounted at
`/src`, the NDK at `/ndk`, and an owned scratch directory at `/out`.

```sh
/ndk/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android30-clang \
  -std=c11 -D_POSIX_C_SOURCE=200809L -Wall -Wextra -Werror -O2 \
  -Wl,-z,max-page-size=16384 /src/aaudio-tone.c -laaudio -lm -o /out/aaudio-tone
/ndk/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-readelf -h -l /out/aaudio-tone
```

On an explicitly owned ARM64 Android test guest, use its isolated ADB server
and serial in place of the placeholders.

```sh
adb -P PORT -s SERIAL push aaudio-tone /data/local/tmp/aaudio-tone
adb -P PORT -s SERIAL shell chmod 755 /data/local/tmp/aaudio-tone
timeout 20 adb -P PORT -s SERIAL shell timeout 15 /data/local/tmp/aaudio-tone
```

Start the Next Generation emulator with `-audio wav` from a fresh owned
working directory. Its host backend writes `qemu.wav` there and can
reopen that file as audio streams change. Save snapshots with distinct
filenames during playback, along with a quiet capture for comparison.
The WAV header in a live snapshot can report zero data bytes.

Run the check on a saved tone capture and its quiet control.

```sh
python3 - captured.wav quiet.wav <<'PY'
import math
import struct
import sys

rate = 48000

def channel(path):
    with open(path, "rb") as wav:
        header = wav.read(44)
        assert header[:4] == b"RIFF" and header[8:16] == b"WAVEfmt "
        assert header[36:40] == b"data"
        assert struct.unpack("<IHHIIHH", header[16:36]) == (16, 1, 2, rate, rate * 4, 4, 16)
        raw = wav.read(10 * rate * 4)
    frames = len(raw) // 4
    return struct.unpack(f"<{frames * 2}h", raw[:frames * 4])[::2]

samples = channel(sys.argv[1])
quiet_peak = max(map(abs, channel(sys.argv[2])), default=0)
for offset in range(0, len(samples) - rate + 1, rate // 2):
    window = samples[offset:offset + rate]
    peak = max(map(abs, window))
    if peak <= max(100, 10 * quiet_peak):
        continue
    magnitudes = {}
    for hz in (400, 440, 480):
        angle = 2 * math.pi * hz / rate
        real = sum(value * math.cos(angle * i) for i, value in enumerate(window))
        imag = sum(value * math.sin(angle * i) for i, value in enumerate(window))
        magnitudes[hz] = math.hypot(real, imag)
    if magnitudes[440] > 5 * max(magnitudes[400], magnitudes[480]):
        print("440 Hz tone found", peak, quiet_peak, magnitudes)
        break
else:
    raise SystemExit("No one-second window with a dominant 440 Hz tone")
PY
```

Expect the check to pass for the tone. Use the quiet file as both
arguments to check that it rejects the control. Repeat the capture with
the known IRIX `sfplay` tone on each engine. Physical speaker, headset,
and route checks remain separate.
