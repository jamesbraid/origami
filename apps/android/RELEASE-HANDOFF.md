# Android release handoff

Android app code, platform pinning, APK packaging and device testing belong
to the Android session. The tasks below cover QEMU release outputs,
frontend integration and release signing.

## Android source pickup

The existing-disk Android implementation for 0.8.0 is code complete and
ready for release-branch integration:

```text
Repository: git@git.octanix.dev:jamesb/sgi-emulator.git
Branch: android-product-runner
Main base: 363ae8ba6d7ce8b1c2a143804b19d1c6157f1b55
Production JNI build: 28e27fc32873031bc38e48a0cdc72e322fa2a224
PR: #353, source ready for review with draft and hold retained
Production JNI version: 0.7.0-346-g28e27fc3
Production JNI build count: 1217
```

The branch groups Android changes by dependency and feature. The cleanup
removes the unreachable app-side CHD-over-NBD exporter and obsolete probe APK
and C graphics example. Native CHD and migration of earlier qcow2 guest writes
remain. The affected libraries passed 294 tests, seven real image-tool cases
and 46 focused Core Android tests. No Android device run is implied by these
host checks. The independent AAudio device control is retained.

The main refresh at `09d57edf` preserved all 14 Android patches unchanged.
The refreshed Core default-offering test and all ten Iris configuration tests
passed. Linux renderer and FFI test targets also type-checked with Iris, QEMU
and rendering enabled. These checks cover the combined Rust source. They
ran no renderer tests, Android build or device test. The exact inputs,
commands and results are at:

```text
/storage/nvme/origami/evidence/android-main-refresh-20261206/tests/
```

Existing receipts retain their original source commits and Git versions.
Both the pre-rebase and pre-consolidation histories are preserved in:

```text
/storage/nvme/origami/evidence/android-history-consolidation-20261206/full-android-provenance.bundle
```

The consolidated source at `42e9d405` also passed a fresh ARM64 JNI link,
stock Kotlin binding generation and both app and instrumentation Kotlin
compilation. The build used the QEMU, Iris, rendering and Android
hardware-buffer features. No APK or device test ran in that check.
Its library, binding, logs and checksums are preserved at:

```text
/storage/nvme/origami/evidence/android-history-consolidation-20261206/logical-series/android-compile/
```

The separate Rust app runner from `2c4b4ec9` linked for ARM64/API 30
with 16 KiB LOAD alignment and no RPATH or RUNPATH. Its verified bytes
and matching NDK C++ library ran on stock ARM64 Android DEV with
16 KiB pages and SELinux Enforcing. `--version` exited zero and printed
`Origami 0.7.0-79-g2c4b4ec9` and the pinned Iris revision. No QEMU
runtime was staged in that native version check. Its build and smoke
receipts are at:

```text
/storage/nvme/origami/evidence/android-current-runner-20261206/
/storage/nvme/origami/evidence/android-preview-arm64-20261206/current-runner/
```

The same runner later booted IRIX 5.3 twice from the installed native library
directory of a separate debug probe. Both runs used standard `run-as`, private
app files, stock Android DEV with 16 KiB pages and SELinux Enforcing. A guest
file survived a clean halt and a new runner opening the same CHD overlay.
Both native stops exited zero. The PROM and base CHD hashes stayed unchanged.
This verifies offline interpreter, serial and overlay operation in the debug
app context. Production app launch, foreground service, graphics, audible
sound, networking and physical Pixels still need candidate checks. The exact
APK identity, commands, transcripts and hashes are at:

```text
/storage/nvme/origami/evidence/android-current-iris-native-20261206/
```

The earlier `28e27fc3` JNI build verified API 30, 16 KiB LOAD alignment,
production exports, locked notices and the Git version. Generated Kotlin
is byte-identical to the previous production binding. The full source
manifest was rechecked after compilation. The production JNI SHA-256 is
`e8574e0e36ee055e486de67bf027f1553e957f1e6e9cc28f085048fde7c0db7a`.

The build evidence and exact logs are at:

```text
/storage/nvme/origami/evidence/android-final-fixes-20261205/arm64-fixed/pending-production-jni/result/
```

This JNI is component build evidence. Build the final native inputs again
with the release version and the notices for the corrected QEMU pin before
assembling the release APK. Keep the current preview QEMU out of the new
class-6 hardware-buffer consumer.

Device QA continues during integration. All seven focused API 36 x86
checks pass with a fake engine, alongside 33 focused JVM tests. The Direct
gesture fixture now acknowledges Android's first fullscreen prompt before
dispatching input. The untraced app APK is unchanged. ARM64 fence logic
passed its matched regression. The matching foreign-pixel and incomplete-fence
native controls later passed on stock ARM64 Android 37.2 with 16 KiB pages.
PixelPattern and current Diagnostics remain unqualified after Android
startup ANRs. The first PixelPattern client also lost its result.
The later current x86 KVM fixture passed eight Diagnostics cases and
captured twelve light/dark phone/tablet states. Those component results
and the ARM64 startup failures are linked from the app plan. The current
host JVM suite also passed all 216 tests with no failures or skips. Both guests, audible
sound, networking, shared-folder writes, background recovery, updates,
signing and Pixel checks remain release acceptance. The current signed
WIP 1155 predates the code-complete source.

## QEMU release session

Repository: `git@git.octanix.dev:jamesb/qemu.git`, branch `sgi-origami`.
Owning files: `packaging/android-build.py`, `packaging/test_android_build.py`
and `.github/workflows/release.yml`.

Release `sgi-origami-11.1.90-7` is published from
`99c1859d312f9cf249e681e6ff6a14c02d590efe`. Its Android runtime archive
SHA-256 is `104a4b61f1b103a3e9642d2b128016fbe2557a70280e44ae03b66972c3f5e465`.
The test companion SHA-256 is
`53cd56afa266567aae8ee4b7005a0b6f6225d170dacf02a6588e02d566a81492`.
Both match the published checksums. Keep these published bytes intact.

### Remove the host RUNPATH before the next release

Both stripped and unstripped release-7 emulators still contain:

```text
$ORIGIN/:/opt/rustup/toolchains/1.100.0-x86_64-unknown-linux-gnu/lib/rustlib/aarch64-linux-android/lib
```

The unchanged frontend staging guard rejected both with exit 1. Its clean
`qemu-img` control exited 0. The receipt selects CHD and assembly coroutines.
Archive and receipt hashes, API 30, 16 KiB LOAD alignment and the defined
`coroutine_asm_switch` symbol passed independent checks. Symbol proof now
works directly on the stripped emulator. These static checks do not qualify
CHD operation or clear the RUNPATH failure.

In the producer, remove absolute build-host RPATH and RUNPATH entries before
computing receipt hashes. Keep the relative paths needed by the package.
Check both emulator copies and add a packaging test that rejects an absolute
entry after a colon. Publish the corrected runtime and checksum-covered test
companion under a new immutable normal release tag. Keep the frontend guard
intact. The exact release metadata, hashes and guard reproduction are at:

```text
/storage/nvme/origami/evidence/android-qemu-release-7-20261206/
```

The five unit programs and C++ runtime passed static checks with no RPATH or
RUNPATH. On stock ARM64 Android DEV with 16 KiB pages, four programs passed.
The coroutine test passed all 15 cases, including `/basic/migrate`.
`test-thread-pool` passed four of six planned cases, then aborted in
`/thread-pool/cancel` with SIGABRT and native exit 134. The single driver
continued, recording 76 successful TAP cases overall. Full unit qualification
remains incomplete. The exact inputs, output and crash record are in that
evidence directory's `device-16k/`. A reviewed source-level cancellation
window is recorded in `thread-pool-cancel-analysis.md` as a candidate, not
a traced cause. Resolve this case as well as the emulator RUNPATH failure.
Unit results do not qualify CHD, IRIX, display, or an APK.

The normal `cargo xtask bump qemu sgi-origami-11.1.90-7` command succeeded
in a disposable source copy. It generated seven platform pins, including the
published Android digest, removed the legacy Android override and preserved
Instigator and stills. The app's tracked pin remains unchanged pending a
qualified runtime and the frontend dependency. Generation evidence is at:

```text
/storage/nvme/origami/evidence/android-qemu-release-7-pin-20261206/
```

## Frontend integration session

Repository: `git@git.octanix.dev:jamesb/sgi-emulator.git`.
Release dependency: PR #364, on branch `qemu-11.1.90-6`.

Complete the normal review and integration of this release dependency
onto `main`. It includes the display-probe, O2+ and catalogue changes
needed with QEMU -6. Tell the Android session the landed revision, or
supply the updated release branch if the QEMU release tag changes.
Observe the repository's existing hold and merge rules.

The Android session owns adding the normal `android-arm64` checksum pin
through `cargo xtask bump qemu TAG` and removing the legacy `[qemu.android]`
overrides. Do not duplicate that platform-pinning change. The separate
legacy CHD round-trip assignment is not required to preserve metadata the
Android session is removing during migration.

After the dependency is integrated, the Android session will rebase its
`android-product-runner` branch, generate the pin, embed the matching source
and notices, and build and qualify the signed ARM64 APK. The release
session need not build the Android app or operate the Pixel devices.

## Release signing owner

The `android-release` environment already restricts deployments to tags
matching `android-candidate-*`. A metadata-only check on 2026-12-06 UTC
confirmed that policy. It found no Android keystore secrets in the
repository or environment and no certificate fingerprint variable.
A 1Password metadata lookup timed out, so it did not establish whether a
maintained key exists in another store.

Provision the maintained release signer in `github.com/jamesbraid/origami`:

- In the protected `android-release` environment, set
  `ORIGAMI_ANDROID_KEYSTORE_BASE64` and `ORIGAMI_ANDROID_KEYSTORE_PASSWORD`.
- Retain the existing `android-candidate-*` tag-only deployment policy.
- Set repository variable `ORIGAMI_ANDROID_CERT_SHA256` to the signer's
  independently recorded SHA-256 certificate fingerprint.

Use the maintained key or provision the first release key with recoverable
storage. The WIP key is disposable and does not establish a release identity.
Return the certificate fingerprint and confirmation of configuration.
Keep the keystore and password in the signing system.

The candidate workflow is not yet on GitHub `main`. The exact
`.github/workflows/android-candidate.yml` file lookup returned HTTP 404,
while the normal release workflow metadata and file lookup both succeeded.
Integrate that workflow from the Android branch before dispatching a
candidate. The configuration evidence is at:

```text
/storage/nvme/origami/evidence/android-release-configuration-20261206/
```

Run the two clean assemblies and signing at the final release candidate,
after the native inputs are qualified. The receipt must identify the exact
APK, source revision and signer.
Pixel qualification and publication then consume that same signed APK.
