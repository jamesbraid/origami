# Android hardware-buffer transport

The Rust Iris producer uses the private extension below to share frames with
Vulkan. QEMU uses the published `android.ahb` protocol.
[QEMU display protocol](https://github.com/jamesbraid/qemu-sgi-origami/blob/b9b1c260796fed3beec69144ccdad5d3e34205e3/docs/interop/display-shm.rst#gpu-frames-on-android-androidahb)

Hardware buffer import requires Android API 31 or later for allocation identity.
On API 30 the app can offer explicit Copy display mode.
[Android release checks](../../apps/android/plan.md#developer-handoff)

Protocol integers are little-endian. The viewer lists storage class 6 before shared
memory, class 1, in `HELLO` and offers `origami.android-ahb` version 1 with an empty
payload. State and feedback regions use shared memory. A producer that supports this
extension accepts version 1 in `WELCOME` and assigns a nonzero extension index. An
Android viewer requesting hardware buffers fails if the extension is not accepted.

After `WELCOME` and before slot announcements, the producer sends extension message
local type 1. Its flags are `F_MUST | F_HANDLE`, its length is 16, and its trailing
64-bit handle field is zero on Android. The descriptor carries one connected private
Unix stream socket. Native handle transactions use this socket, never the main stream.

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

## First write and frame ownership

The viewer sends the import-ready acknowledgement after GPU initialization.
It first imports the allocation into dedicated Vulkan image memory, initializes
its image layout, releases ownership to `VK_QUEUE_FAMILY_FOREIGN_EXT`, and waits for the
submission fence. It then sends extension local type 2 on the main stream with `F_MUST`
and length 32:

| Offset | Size | Field |
|---:|---:|---|
| 8 | 8 | Session ID |
| 16 | 8 | Generation |
| 24 | 4 | Region ID |
| 28 | 4 | Reserved, zero |

The producer must not lock, write or publish the slot before the matching acknowledgement.
The receiver rejects a frame sent before acknowledgement. The producer completes `AHardwareBuffer_unlock` before publishing a frame. The viewer acquires
foreign queue ownership before GPU access, releases it afterwards, and retains the frame
lease and buffer until the release submission's fence completes. GPU idleness alone does
not perform an ownership release.

A graceful detach uses extension local type 3 (`DRAIN`) and local type 4
(`DRAINED`), each with `F_MUST` and length 24. Both carry the session ID at
offset 8 and a nonzero drain serial at offset 16. The viewer first stops new
frame requests and returns queued, unsubmitted leases. It waits for submitted
GPU work to complete its foreign ownership release before sending `DRAIN`.

The producer stops new publication, cancels wholly unsent frames, and retains
partially sent frames as started leases. It continues to observe release words
and producer write fences. It queues `DRAINED` behind earlier messages only
after every started lease has been released and every producer write has
completed. A repeated `DRAIN` with the same serial is idempotent. A different
serial during drain is an error. The viewer closes only after the matching
`DRAINED`. EOF, timeout or device loss is not a drain acknowledgement.

On resize or disconnection, the producer retires the old pool. It must never recycle an
old allocation into a new connection while a viewer may still use it. The viewer keeps
old GPU-held buffers alive across disconnect and waits for them before starting a new
hardware-buffer session. A failed or lost device must report an unavailable display.
The producer must not use `IMPORT_FAILED` to reclaim a slot while GPU work may still
reference it.

## Test evidence and release checks

The x86-64 probe verified buffer identity and foreign queue ownership
across import, transfer, and fence completion. Later ARM64 app runs
showed changing guest pixels and zero viewer CPU-copied pixel bytes
for Octane at 4 KiB and Indy at 16 KiB. Test 18 restored the Octane
X root picture after a Console round trip.

The counters measure application-level copies from the published frame
to the viewer. Driver-internal work during `AHardwareBuffer_lock`
falls outside that measurement. Repeat the real guest checks on the
release APK and physical Pixels, including resize, drain, screen wake,
and display availability after device loss. The
[zero-copy requirements](../../apps/android/plan.md#match-the-desktop-zero-copy-boundary)
record the test scope.
