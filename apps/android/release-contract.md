# Android QEMU release archive

Origami takes the Android archive URL and SHA-256 from
`qemu.platforms.android-arm64` in `runtime.lock`. The normal release contains
three programs under `bin/`, the NDK C++ runtime under `lib/`, license texts
under `licenses/`, and `android-build-receipt.json`. Staging and APK
verification check those bytes against the archive. The Android runner checks
the signed provenance and the native program hashes. The machine list comes
from the packaged executable's `query-sgi-machines` reply. The display and
input paths use display-shm, so the APK needs no QEMU keymaps.
[QEMU Android release](https://github.com/jamesbraid/qemu-sgi-origami/releases/tag/sgi-origami-11.1.90-6)

Release `sgi-origami-11.1.90-6` contains QEMU at
`b9b1c260796fed3beec69144ccdad5d3e34205e3`. The archive SHA-256 is
`4bca327d2a70c295e8f48249cd597750e1136198130ac3455eee7482f6a7fe74`.
Its receipt records NDK `28.2.13676358`, API 30, 16 KiB alignment, CHD and
`--with-coroutine=asm`. All three program hashes must match the receipt.
[Published archive](https://github.com/jamesbraid/qemu-sgi-origami/releases/download/sgi-origami-11.1.90-6/sgi-origami-11.1.90-6-android-arm64.tar.gz)

The app verifies the defined `coroutine_asm_switch` text symbol. For the
stripped -6 archive, set `ORIGAMI_ANDROID_QEMU_UNSTRIPPED` to the release's
unstripped system emulator. Verification checks its SHA-256 against the
receipt before reading the symbol. The -6 receipt names
`4d09087aecd96139be6c4821f4d381a77879de718abc401c089977e06f177f93`
for that file. The stripped archive alone cannot complete staging.
[QEMU Android build](https://github.com/jamesbraid/qemu-sgi-origami/blob/b9b1c260796fed3beec69144ccdad5d3e34205e3/packaging/android-build.py)

For hosted builds, place the same ELF at the top level of
`android-native-inputs.tar.gz` as `qemu-system-mips64-unstripped`. The
bundle checksum covers the file. Candidate signing and release
verification each check it against the QEMU archive receipt. The signed
candidate artifact carries the ELF for verification, and the release
publishes the APK, its receipt, corresponding source and notices.

Stage with `stage-native.sh OUT FFI RUNNER --qemu-archive ARCHIVE NDK`. Pass
the same archive to the signer and verifier through
`ORIGAMI_ANDROID_QEMU_ARCHIVE`. Staging writes `qemu/release.json` with the
archive and file hashes. Unqualified diagnostic APKs check the QMP
`display-shm` device type and the CHD drivers at startup.

## Hardware-buffer frames

QEMU implements display protocol 4 with `android.ahb` version 1 and storage
class 6. The device uses the normal `display-shm` options. After
`WELCOME`, extension message 1 passes a Unix stream socket. On the main
stream, each class 6 `REGION` describes an AB24 plane with a byte stride
and carries no descriptor. On the side stream, `DAHB` and the little-endian
region ID precede the native Android buffer handle. Class 2 identifies a
Linux DMA-BUF slot. [QEMU display protocol](https://github.com/jamesbraid/qemu-sgi-origami/blob/b9b1c260796fed3beec69144ccdad5d3e34205e3/docs/interop/display-shm.rst#gpu-frames-on-android-androidahb)

QEMU completes its producer-side write before lending a frame. The viewer
can receive the frame before it reads the side handle and waits for the
matching buffer. The renderer acquires foreign ownership for sampling and
waits for the GPU fence before releasing the lease. Native buffer lock and
unlock transfer foreign ownership under the Vulkan external memory rules.
[Vulkan specification](https://docs.vulkan.org/spec/latest/chapters/memory.html#memory-external-android-hardware-buffer) Two credits let the
viewer retain one frame for zoom and pan while receiving a replacement.
During teardown it stops requests, waits for local leases to finish and
closes the viewer. The Rust Iris producer also supports explicit readiness
and drain acknowledgement on its private extension.
[QEMU hardware-buffer producer](https://github.com/jamesbraid/qemu-sgi-origami/blob/b9b1c260796fed3beec69144ccdad5d3e34205e3/ui/display-shm-ahb.c)

## Release checks

On ARM64 Android with 16 KiB pages, verify the exact shipped QEMU and
helpers with a CHD round trip, a boot to IRIX and an imported picture.
Record two granted credits, the producer pool size, a retained zoom and
pan without new guest frames, and the arrival of a replacement slot.
Check the viewer copy counters, release of both leases and reattachment
after teardown.

Record the tested archive and executable digests in
`qemu-capabilities.json`. Set `direct_chd` and `android_ahb` to true and
`display_protocol` to 4 once those checks pass. Pin the receipt as
`qemu_capabilities_sha256` in `release-inputs.lock`. Review and pin the
corresponding source and notice bytes there, using
`qemu_release_archive_sha256` to identify the reviewed binary archive.
