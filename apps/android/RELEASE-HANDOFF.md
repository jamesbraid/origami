# Android integration handoff

The Android implementation for 0.8.0 is ready for integration. The integration
and release owner takes the runtime pin transition, final native build, signing,
release-candidate checks and publication. Install IRIX remains deferred to 0.9.0,
with 0.10.0 as fallback.

## Source pickup

```text
Repository: git@git.octanix.dev:jamesb/sgi-emulator.git
Branch: android-product-runner
PR: #353, draft and hold retained for integration
CI-tested implementation: 23fd0572492129e6bb7bdd42a80d9fa01507426e
Tested main base: 363ae8ba6d7ce8b1c2a143804b19d1c6157f1b55
Implementation series: 14 commits
```

Closeout changes only documentation. The implementation and tests are identical
to the CI-tested revision above. Rebase onto current main when integrating the
runtime dependency. Preserve main's QMP socket fix and shared version reporting.
Untracked installer prototypes in the worktree are outside this branch.
The Iris pin remains `6d11fc625fa3913c566f16e969c953ec5aafab23`.

The separate host documentation is in `jamesb/origami`, branch
`emdash/android-tc623`, commit `edf5adaca2094cd43904872c5335410a230fa0eb`,
PR #5338. Its hold remains for the integrator.

Android exposes Iris Indy and QEMU Octane2 through the core allowlist. It includes
existing-disk import/download, sound, networking, shared folders, foreground
sessions and the native display path. Copy mode is opt-in. Trackpad remains the
provisional default. [Product scope and decisions](plan.md)

## Verification available to the integrator

- Required Forgejo CI passed on the tested revision: eight successful jobs and
  two configured Bindings skips. This includes native Windows/WinUI, the full
  GTK scenario run with its recorded platform skips, CLI, GUI and Linux bindings.
- Separate Android component receipts cover 216 JVM tests, the synthetic
  34-state screenshot matrix, matched large-text and RTL regressions, ARM64
  API 30/16 KiB JNI and runner links, and native Vulkan safety controls.
- The native Iris runner reached IRIX 5.3 serial login twice in a standard debug
  app context on stock ARM64 Android with 16 KiB pages. A guest file survived
  clean restart. This was offline serial/storage evidence, not the final APK.
- Emulator 37 Next Generation booted the stock ARM64 Android 17 DEV image.
  The live shell verified aarch64, arm64-v8a, API 37/full 37.2, 16 KiB pages,
  build DP21.261120.006, Enforcing and boot completion.

```text
/storage/nvme/origami/evidence/android-main-refresh-20261206/ci/23fd0572/
/storage/nvme/origami/evidence/android-summary-adaptive-20261206/
/storage/nvme/origami/evidence/android-current-iris-native-20261206/
/storage/nvme/origami/evidence/android-preview-arm64-20261206/
```

## Integration and release punchlist

1. Integrate the QEMU dependency, currently #364. Consume a corrected immutable
   normal Android release with CHD and assembly coroutines. Published
   `sgi-origami-11.1.90-7` fails the unchanged staging guard because both emulator
   copies retain an absolute build-host RUNPATH. Its thread-pool cancellation
   test also aborted on 16 KiB ARM64 Android. The QEMU owner handles
   `packaging/android-build.py`, `packaging/test_android_build.py`, unit fixes
   and release archives. Preserve the staging guard and published bytes.
2. Run `cargo xtask bump qemu TAG` for the qualified release. Consume its Android
   URL and SHA-256 from `runtime.lock`, removing the legacy `[qemu.android]`
   override through the normal bump. Rebuild matching runner, JNI, notices and
   staged inputs. [Archive checks](release-contract.md)
   Runtime evidence and the successful bump-generation check are at:

   ```text
   /storage/nvme/origami/evidence/android-qemu-release-7-20261206/
   /storage/nvme/origami/evidence/android-qemu-release-7-pin-20261206/
   ```

3. Provision maintained signing in `github.com/jamesbraid/origami`. The protected
   `android-release` environment keeps its `android-candidate-*` tag policy.
   Supply `ORIGAMI_ANDROID_KEYSTORE_BASE64`, `ORIGAMI_ANDROID_KEYSTORE_PASSWORD`
   and the public repository variable `ORIGAMI_ANDROID_CERT_SHA256`. The last
   metadata check found none configured. No secret values were read.
4. Build and qualify the exact ARM64 candidate against both guests, direct CHD
   and NBD, input/serial, audible audio, networking, shared-folder writes,
   background/thermal controls, updates, 16 KiB pages and zero viewer CPU pixel
   copies. James performs the agreed Pixel checks. Run the two clean assemblies
   only at the final candidate stage. [Complete acceptance list](plan.md#verification-and-release)

Updates from higher-numbered previews need the existing version-code override
and the same certificate. No newly qualified signed release APK is available.
[Build, signing and publishing](README.md)

## Remaining QA evidence limits

The uncommitted actual-window screenshot experiment is excluded from the branch.
Its UI assertions and PNG integrity checks passed, but visual review found
previous-state frames in some files. No actual-window image set from this
experiment is accepted as a complete state matrix. The tested branch retains its original
synthetic-density fixture. Any reuse needs compositor synchronization first.

```text
/storage/nvme/origami/evidence/android-integration-closeout-20261206/
/storage/nvme/origami/evidence/android-actual-window-matrix-20261206/visual-review/
```

PixelPattern remains unqualified. A reusable ARM64 diagnostic pair and exact
selector are recorded below. Its renderer matches the tested source, while the
rest of the APK is an older fake-Core application. The optional DEV run was
interrupted for this handoff during boot. No APK was installed and no test ran.
All owned emulator runs stopped normally and retained profiles were preserved.

```text
/storage/nvme/origami/evidence/android-pixelpattern-readiness-20261206/
/storage/nvme/origami/evidence/android-pixelpattern-dev-20261206/
```
