# Origami for Android

## Android release checks

Origami 0.8.0 runs existing IRIX disks on Iris Indy and QEMU Octane2.
The Android product developer owns integration and release. The app is in
[PR #353](https://git.octanix.dev/jamesb/sgi-emulator/pulls/353). Runtime
and device qualification remain open. The exact signed ARM64 APK must pass
the checks below before handoff and publication.

The canonical Android UX is in the private `origami-design` repository:
[design and state tables](https://git.octanix.dev/jamesb/origami-design/src/branch/main/ux/design/android/DESIGN-android.md),
[tokens](https://git.octanix.dev/jamesb/origami-design/src/branch/main/ux/design/android/tokens.md), and
[implementation and test plan](https://git.octanix.dev/jamesb/origami-design/src/branch/main/ux/design/android/IMPLEMENTATION.md).
Use the later decisions below where they supersede older design proposals.
[Screen states](SCREEN-STATES.md) records implementation and evidence by screen.

The release supports local imports and verified downloads, graphics and serial,
sound, outbound networking, shared folders, and concurrent guests within the
core memory budget. Machines keep running in the background by default, with an
optional pause preference. Thermal pause includes a notification and Resume.
Trackpad is the provisional touch default. Direct touch is available. Pointer
names remain centralized so they can change. Display copying is explicitly
opt-in and is off by default. Install IRIX is deferred to 0.9.0, with 0.10.0
as fallback.

Only Iris Indy and QEMU Octane2 appear in New machine. An approved model that
cannot fit remains visible and disabled with the core's reason. Do not impose
an assumed fixed minimum-memory prohibition. About displays and copies the
core's version information. Global Diagnostics works without a machine.
Android QEMU disables inbound forwarding and launches with `ipv6=off`, without
`hostfwd` or `guestfwd`. Existing desktop forwards remain removable while a
machine is stopped. Guest access to device loopback follows desktop behavior.

### Source review fixes

The reviewed corrections cover notification ID separation, guest navigation
and input ownership, bounded coalescing of state and display updates, Direct
touch gestures, and Vulkan fence and surface recovery. Independent source
review cleared these changes. The integrated historical build passed 33 focused
JVM tests and seven API 36 x86 device checks with a fake engine. These checks
are not real guest or final-candidate acceptance.

The normal production JNI from `28e27fc3` linked for ARM64, API 30 and 16 KiB
pages with `qemu,iris,render,android-hardware-buffer`. Its exports and notices
were checked. This is a link result, not a finished APK qualification. The
native foreign-pixel and incomplete-fence controls passed on stock ARM64
Android 37.2 with 16 KiB pages. Their renderer inputs match `42e9d405`.
PixelPattern and the current Diagnostics layouts remain unqualified:
Android reported startup ANRs, and the first PixelPattern client
lost its result after timing out. Earlier display fixtures retain their
own source and device scope. The current device receipt is:

```text
/storage/nvme/origami/evidence/android-final-fixes-20261205/arm64-fixed/native-controls-7243ae0/retained-four-vcpu/
```

The matching current Diagnostics fixture later passed eight tests on
stock API 36 x86_64 with KVM: four at 360 dp and four at 640 dp.
Twelve light/dark captures passed format checks and visual inspection.
This covers the copied report, command-line fold, group display, error
state and tablet dismissal. Its displayed machine and pixel values are
synthetic input. It does not qualify ARM64 deployment or the full APK.

```text
/storage/nvme/origami/evidence/android-current-diagnostics-x86-device-20261206/
```

The same current snapshot passed the existing host JVM suite in one
offline invocation: 216 tests across 41 suites, with no failures or skips.
Both polling cases passed, including suppression of a late result after
cancellation. Native inputs and staged source hashes were unchanged.

```text
/storage/nvme/origami/evidence/android-current-diagnostics-x86-20261206/jvm/
```

The newer official DEV preview also completed a full ARM64 boot with
16 KiB pages on the same pinned Next Generation backend. Its live
identity is build `DP21.261120.006`, Android release 17, SDK 37 and
full SDK 37.2, codename `DEV`, preview SDK 3801. This is host boot
qualification. Application and Pixel release checks remain open.
The input and stock boot receipts are at:

```text
/storage/nvme/origami/evidence/android-preview-arm64-20261206/
```

### External inputs and ownership

The QEMU maintainers own QEMU source, its Android build, coroutine backend,
release archives and the CHD version-bump fix. The Android product owner
consumes the normal QEMU archive and owns integration and platform pinning.
The [release handoff](RELEASE-HANDOFF.md) names the QEMU deliverables and
[archive contract](release-contract.md) specifies the binary checks. Keep the
legacy Android pin unchanged until the corrected immutable normal release and
its main-branch dependency are available. Do not substitute an unreviewed local
QEMU build.

The normal QEMU build at `baf41c3e` passed 78 native test cases on ARM64
Android with 16 KiB pages, but an absolute host RUNPATH prevents staging.
The release owner must correct packaging and publish a new immutable archive.
The archive needs the full package version, matching source and notices,
proof of the defined assembly coroutine switch, and the five matching native
test binaries. Bind that proof and the test bytes to the published archive.
The previously published `sgi-origami-11.1.90-6` archive alone does not provide
all of that proof.

After the dependency lands, use the normal QEMU version bump and verify the
archive URL, checksum, source, notices, runtime lock, CHD overlay, protocol 4
hardware-buffer ABI and launch arguments. Rebuild JNI with matching notice
bytes. QEMU uses Android's `android_res_nsend()` resolver and must follow
Private DNS and VPN. Iris uses its separate app resolver. Shared folders use
Origami's switch and NFS at `10.98.0.4`. QEMU reaches the switch through an
app-private Unix socket. Files must survive removal of a share attachment.

The product pins Iris `6d11fc625fa3913c566f16e969c953ec5aafab23` for its
Android audio startup and disk-write observer. The matching Iris source must
be available to the release build. [Iris runtime configuration](iris-runtime-mode.md)
records its CPU policy. The release owner provisions maintained signing and
Play access. James will perform the agreed physical Pixel checks. Use the
core's approved media manifests and keep guest firmware and disks out of the APK.

## Developer handoff

Start with [README](README.md), [screen states](SCREEN-STATES.md), the private
Android design, [release handoff](RELEASE-HANDOFF.md), and
[QEMU archive contract](release-contract.md). The product branch contains the
Android app and shared core. The original detailed plan is preserved in the
history-consolidation evidence. Its early spike commands and old build results
are not release instructions.

Use `fans.irix.origami` as the production application ID. Minimum Android is
API 30, with API 37 compile and target SDK. Recheck Play's current target rule
before submission. Build ARM64 for release and x86_64 for emulator diagnostics.
Record the exact SDK, NDK, Rust, Gradle, dependencies, product and engine
revisions, native payload hashes and build inputs. NDK r28c is the planned
initial reproducible toolchain. Verify 16 KiB ZIP and ELF alignment and the
native dependencies in the packaged APK.

Use the shared core for machine state, validation, operations, console and UI
copy. Android provides Compose screens, service and system integrations. Keep
private control sockets, supervised child processes and machine-owned storage.
Media imported through Android Files is copied to private staging with space,
validation, progress, cancellation and recovery checks. Preserve the original
media and per-machine overlays and NVRAM. Accept supported standalone raw and
CHD images and self-contained QEMU qcow2. Reject external backing paths.
Downloads and firmware stay outside source trees and the APK.

The foreground service owns running sessions across Activity recreation.
Notifications reopen the correct machine and offer applicable controls. The app
explains denied notification permission and reports interruptions after Android
stops it. It must not leave orphaned workers on startup, stop or failure.
Drives permit live CD changes when the core allows them. The app provides
library and machine states, setup and settings, screen and console, diagnostics,
CPU load, About, input and accessibility in the specified adaptive layouts.
Use shared copy, Material theme and fallback colours, and light and dark states.

QEMU uses its native CHD driver with per-machine qcow2 overlays, as on desktop.
The old app-side CHD-over-NBD exporter has been removed. Migration still adopts
backingless overlays from earlier previews and preserves their guest writes.
Generic external NBD support and its release test remain separate.

The normal display path imports Android hardware buffers into Vulkan and keeps
frame leases until GPU work completes. Errors stay observable. Copy mode
requires explicit user selection. Zero-copy acceptance measures the viewer
boundary and requires real changing guest frames and zero CPU-copied pixel
bytes. Producer staging copies are a separate post-release project.

## Release roadmap

| Release | Scope |
|---|---|
| 0.8.0 | Existing disks on Iris Indy and QEMU Octane2, including the agreed Android UI, input, graphics, console, audio, outbound networking, shared folders, background and thermal controls. Ship only after the release checks and physical acceptance below. |
| 0.9.0 | Target Install IRIX: stage private disc folders, package Instigator, validate and serve approved media, support the installer network mode and complete an installation through the app guide. |
| 0.10.0 | Fallback for Install IRIX if media, networking or the complete installation is not qualified for 0.9.0. |

## Test evidence

Historical receipts establish their named revisions and environments only.
They do not qualify a newer source tree, its final JNI, the corrected QEMU
archive or a signed release candidate. Keep component checks, fake engines,
x86 diagnostics, ARM64 guest checks and physical-device acceptance separate.

- At `6b8b0e40`, host checks passed 735 Rust tests with 19 ignored, 12 archive
  tests and formatting. A matching x86 build with settings fixture updates
  passed 208 JVM tests and seven runtime-data and shortcut checks.
- The integrated source-review build passed the 33 JVM and seven fake-engine
  x86 checks described above. The `28e27fc3` production JNI linked separately.
  The matching native controls later passed. PixelPattern and current
  Diagnostics remain unqualified after the recorded Android startup failures.
- Signed WIP build 1155 from `c5cfb3e5` reached Iris IRIX 5.3 graphical login
  on ARM64 Android with 16 KiB pages. Trackpad input moved the pointer and
  diagnostics reported imported frames with zero viewer CPU-copied pixel
  bytes. Home and return then hit a Vulkan import timeout. Reopening Screen
  recovered. The later source and automatic recovery still need qualification.
- Earlier 4 KiB ARM64 Octane testing reached serial login using a direct CHD,
  survived Home and return, stopped and retained a guest write after restart.
  The earlier 16 KiB Octane run crashed before login with the old coroutine
  backend. Neither result qualifies the corrected published runtime.
- The x86 UI matrix contains 136 light/dark synthetic component captures from
  partial runs. Separate actual-window fixtures cover selected screens. Global
  Diagnostics has corrected no-machine captures at compact and expanded widths
  in both themes. These are not a full clean matrix or real guest acceptance.
- Synthetic audio and graphics tests establish their component paths only.
  Audible guest playback, device audio routing, current native controls and
  real guest rendering remain release checks. The independent
  [AAudio tone control](diagnostics/aaudio-tone.md) helps distinguish host audio
  output from guest audio output.

Evidence is retained under `/storage/nvme/origami/evidence/` by receipt name,
including `android-final-fixes-20261205`, `android-candidate-1155-20261205`,
`android-test25-20261203`, `android-qemu-build-baf41c3e-20261205`,
`android-ux-matrix-20261205` and `android-diagnostics-groups-20261205`.
Read each receipt for its precise artifact hashes, revision and limitations.

## ARM64 acceptance

First test the exact installed candidate in a full ARM64 Android emulator using
Google Emulator's Next Generation backend. Record backend and build identity,
`uname -m=aarch64`, `ro.product.cpu.abi=arm64-v8a`, API, page size and
`sys.boot_completed=1`. The 16 KiB path must report 16384 bytes. An x86 guest,
translated userspace or older classic backend is diagnostic evidence only.
If the stock emulator cannot start, retain the error and leave the check open.

Run the published matching QEMU `test-coroutine`, `test-thread-pool`,
`test-aio`, `test-aio-multithread` and `test-block-iothread` on 16 KiB ARM64.
Boot the installed candidate to IRIX login on Indy and on Octane2 with both
direct CHD and NBD. Check input, output, changing graphics, background running,
resume, concurrent guests and clean shutdown. Mount and write a shared folder
from each guest and verify the same bytes in Android Files. Reboot and confirm guest
writes persist. Record an actual signed-candidate guest boot before handoff.

Use approved, hash-verified test inputs: Indy with IP24 PROM 5.3 Rev B10 and
IRIX 5.3, and Octane2 with IP30 PROM 4.17 and IRIX 6.5.30. Record complete
media hashes and revisions. Iris currently needs a local Indy PROM. Use the
[published disk index](https://origami-dist.irix.fans/disks/index.json) and
pinned source manifests to verify sizes, URLs and hashes.

### Pixel test handoff

James will install the signed APK and perform physical checks. Start with the
Pixel 9 Pro and Pixel Tablet, subject to his approved procedure. Record model,
Android build, API, ABI and page size for each. Verify the certificate and APK
SHA-256 before installation and use the
[device receipt command](README.md#capture-device-evidence) to record installed
bytes. Deliver the same artifact whose receipt and device results are retained.

An earlier Pixel Tablet run displayed QEMU graphics and a boot chime, but the
picture was rotated 90 degrees. The identity-transform fix passed a four-rotation
regression. Retest orientation on the physical tablet with the candidate.

For each guest on each device, record graphical and serial login, input, sound
and audio route, networking, clean stop and next boot. Capture the guest picture
and display counters from the same run. Require changing frames, GPU imports
and zero viewer CPU-copied pixel bytes with copy mode off. Test the same-key APK
update and verify the existing machines and guest writes survive. Include a
16 KiB physical run when available and record its actual page size.

## Verification and release

Complete these checks against the exact source, dependencies and signed APK
intended for release. Record failures and limitations alongside each result.

- [ ] Run required desktop and Android CI, affected engine and product contract
  suites, frame and binding checks and focused Android tests at the release
  pins. Consume the QEMU release owner's matching qtest receipts. Run the latest native graphics safety controls and
  PixelPattern on stock Android. Investigate the unresolved native display
  status `-7` if it recurs. Component success does not explain it.
- [ ] Verify native library ABI, API level, dependencies, 16 KiB alignment,
  process execution under the installed app UID, executable paths, versions,
  protocol 4 and the released QEMU coroutine symbol and test bytes.
- [ ] Check New machine, approved models and memory reasons, local and ready
  media, name and identity validation, space errors, metered confirmation,
  download retry, corrupt-cache recovery, cancellation and process restart.
  Verify firmware access after Activity destruction and storage preservation.
- [ ] Check library states, machine actions, Settings, removable media, shared
  folders, Preferences, Diagnostics and About. Verify core version display and
  copy, notification permission changes, per-machine notifications and dialogs.
  Complete the actual compact and expanded light/dark state matrix. Check font
  scales, RTL, TalkBack, physical resizing and rotation.
- [ ] Exercise touch modes, mouse capture and release, hardware keyboard,
  modifiers, extra keys, Type text, console input and selection, predictive Back,
  fullscreen, zoom and pan. Verify navigation and surface recreation retain
  the intended guest and input ownership.
- [ ] Qualify both real guest graphics paths with copy mode off. Compare output
  with engine captures, including colour, cursor, damage, resize, reconnect,
  screen/console switching and screen-saver wake. Run the explicit copy control
  separately and verify its nonzero copy count. Check slot and lease bounds.
- [ ] Test known guest audio on both engines through speaker and headset,
  including focus loss, route change, background, pause and resume. Distinguish
  successful stream admission from audible guest output.
- [ ] Verify offline and outbound networking for both engines, including guest
  DNS and TCP over Wi-Fi and cellular, network changes, Private DNS and VPN.
  Exercise API 37 local-network permission denial, grant and continuation.
  Verify Private mode and the Android forwarding restrictions.
- [ ] Run both guests concurrently within the core memory budget. Check
  background default and pause preference, notification controls, thermal pause
  and Resume, Activity recreation, screen lock, denied permissions, force-stop,
  process-death recovery, disk write errors and worker cleanup.
- [ ] On the approved Pixel phone and tablet, cold-boot each guest five times.
  Require desktop login within three minutes, correct `hinv`, serial I/O,
  touch and physical input, audible sound, networking, clean stop and retained
  guest writes. Run a 30-minute background session with the lifecycle checks
  above. Record exact product and engine revisions, asset hashes and results.
  Include API 30 and API 36 compatibility and API 37 ARM64 16 KiB checks.
- [ ] Run the display endurance check for each engine: 30 minutes with a flat
  live-slot count and p95 input-to-visible response below 200 ms in a repeatable
  guest redraw scenario. Record device and driver versions and the measurement.
- [ ] Independently review the full diff and receipts, including production,
  test and comment lines added. Resolve review and required CI failures before
  releasing the hold. Do not infer acceptance from passing component checks.
- [ ] At the final release-candidate stage, assemble two clean APKs from the
  same revision and staged native inputs, compare them, run the candidate JVM
  suite and assemble instrumentation. Verify the maintained signing certificate,
  production package ID, version code, installed update and retained data.
- [ ] Retain the Google Play pre-launch report. Verify the bundle on the device
  matrix and file the `specialUse` foreground-service declaration for Play.
  Keep store publication separate from APK qualification.
- [ ] Package the exact qualified APK, checksum, matching source and build
  instructions, and complete native, Rust and Maven notices. Embed the combined
  notices through `ORIGAMI_NOTICES`. Preserve artifact identity through signing
  and publication. Add the release changelog before the public tag.

The hosted candidate and release process is in
[README](README.md#build-a-hosted-release-candidate) and the
[release workflow](../../.github/workflows/release.yml). The final candidate
uses the maintained signing environment and an `android-candidate-<version>`
tag. After qualification, publish the exact candidate run and APK digest from
the same source revision. Verify the tag, checksum, signer and notices.
