# Android hardware-buffer transport

Hardware buffers are one kind of the `qemu.gpu-buffers` extension (kind 6, storage
class 6). QEMU's pinned build still speaks the published `android.ahb` protocol, which
the viewer also offers.
[QEMU display protocol](https://github.com/jamesbraid/qemu-sgi-origami/blob/b9b1c260796fed3beec69144ccdad5d3e34205e3/docs/interop/display-shm.rst#gpu-frames-on-android-androidahb)

Protocol integers are little-endian. The viewer lists storage class 6 in `HELLO` when
its GPU device has `VK_ANDROID_external_memory_android_hardware_buffer` and
`VK_EXT_queue_family_foreign`, with the `qemu.gpu-buffers` kind descriptor (RGBA bytes,
`GPU_SAMPLED_IMAGE` usage) and `android.ahb` for the QEMU that predates the contract.
State and feedback regions use shared memory.

After `WELCOME` and before slot announcements, the producer sends the side-socket message
(local type 1 of either extension). Its flags are `F_MUST | F_HANDLE`, its length is 16,
and its trailing 64-bit handle field is zero on Android. The descriptor carries one
connected private Unix stream socket. Native handle transactions use this socket, never
the main stream.

An Android `REGION` has `F_MUST` without `F_HANDLE`, kind 3, storage 6, and read
access. Its size is `stride * height * 4` bytes. Its 32-byte payload is:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | Version, 1 |
| 4 | 4 | Width in pixels |
| 8 | 4 | Height in pixels |
| 12 | 4 | Android format, 1 (`R8G8B8A8_UNORM`) |
| 16 | 4 | Stride in pixels |
| 20 | 4 | Reserved, zero |
| 24 | 8 | Nonzero generation |

Android slots store pixels as red, green, blue and opaque alpha bytes.
The buffer format defines the sampling order. Use the head's FourCC
for shared-memory slots.

Widths and heights are 1 to 16384. Stride must cover width. The receiver permits at
most 16 live, waiting, in-flight retired or GPU-held slots and at most 1 GiB of their
combined logical size. It checks the received buffer's description against the region,
including one layer, CPU-write and GPU-sampled usage. It obtains the system-wide buffer
ID at runtime and rejects simultaneous aliases. `AHardwareBuffer_getId` is looked up
dynamically so API 30 has no link-time dependency on it.

Each handle transaction starts with exactly 32 bytes on the side socket, immediately
followed by one `AHardwareBuffer_sendHandleToUnixSocket` transaction:

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | ASCII `OAHB` |
| 4 | 2 | Version, 1 |
| 6 | 2 | Header length, 32 |
| 8 | 8 | Session ID from `WELCOME` |
| 16 | 8 | Nonzero generation |
| 24 | 4 | Nonzero region ID |
| 28 | 4 | Reserved, zero |

The sender serializes transactions. Main-stream regions and side-stream handles can
arrive in either order. The receiver reads exactly the header length before calling the
NDK handle receiver, and bounds unmatched records and frames. A malformed, duplicate,
stale, truncated or stalled transaction ends the session. The current partial-header
and handle-receive deadline is two seconds.

## Frame ownership

The producer fills a buffer with `AHardwareBuffer_lock`, unlocks it, then publishes a
frame; it never writes a buffer it has lent. The viewer imports a buffer when its first
frame arrives, so the first acquire from the foreign queue family starts from an
undefined layout, which keeps what the producer wrote. Around each draw the viewer
acquires foreign queue ownership, samples the image, and releases ownership; the frame
lease and the buffer are held until the GPU is idle. A buffer that is not what its
`REGION` says is answered with `IMPORT_FAILED` (representation).

There is no import-ready or drain message. A producer retires a closed connection's
slots, and the operating system keeps a buffer's memory while the viewer holds its
reference.

## What the counters measure

The viewer's copy counters measure application-level copies from the published frame to
the viewer. Driver-internal work during `AHardwareBuffer_lock` falls outside that
measurement. A real guest should show changing frames, GPU imports and zero CPU-copied
pixel bytes.
