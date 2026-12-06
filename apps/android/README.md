# Build and sign Origami for Android

The [product plan](plan.md#android-release-checks) records the required
features and release checks. The [screen inventory](SCREEN-STATES.md)
records UX evidence. The [release handoff](RELEASE-HANDOFF.md) names the
remaining QEMU, integration and signing inputs.

The current signed ARM64 preview is code 1155, version
`0.7.0-284-gc5cfb3e5`, package `fans.irix.origami.integratedwip`.
Its receipt is in `android-combined-1155-20261205` in the evidence store.
That exact APK reached the IRIX 5.3 graphical login on 16 KiB ARM64 Android
and delivered trackpad input. Diagnostics recorded 136 frames, 15,860
GPU-imported lines and zero viewer CPU-copied pixel bytes with copy mode off.
The sealed result is in `android-candidate-1155-20261205/lab-arm64-16k`.
A later Home/return kept the guest alive but lost the display after a Vulkan
import timeout. The branch contains the recovery fix and later UI changes.
The signed preview predates them. Audible sound, networking, shared-folder
writes and final release qualification remain open. This preview uses a
disposable signer and the old QEMU pin.

## Sideload a preview

Copy the APK to the device and open it in Android Files. Allow Files to
install from this source if Android asks. With USB debugging, accept the
device's prompt and choose its serial from `adb devices -l`. Set
`DEVICE_SERIAL` to that serial and `APK_FILE` to the signed APK path:

```sh
adb devices -l
adb -s "$DEVICE_SERIAL" install -r "$APK_FILE"
```

An update needs the same application ID and certificate and a higher update
code. Keep its [device receipt](#capture-device-evidence) with the test results.

## Select an existing disk

Open **Machines → New machine**, choose Indy or Octane2, and select a
ready-made IRIX disk or a local image. Supply the matching PROM when asked.
For local files, set `ROM_FILE` and `DISK_FILE` to their paths and copy them:

```sh
adb -s "$DEVICE_SERIAL" push "$ROM_FILE" /sdcard/Download/
adb -s "$DEVICE_SERIAL" push "$DISK_FILE" /sdcard/Download/
```

If the files are absent from the picker's **Downloads** view, use its location
menu to open internal storage's **Download** folder. Leave space for the
source, staging and imported copies. The existing fixtures pair these files:

| Engine and model | PROM | Existing IRIX disk |
|---|---|---|
| Iris Indy | `ip24prom-5.3revb10.bin` | `indy-uber-ad5c07c6.chd` |
| QEMU Octane2 | `ip30prom-4.17.bin` | `ip30-uber-961102a8.chd` |

Check input with the device upright and rotated, with copy mode off. Save
changing guest screenshots and the machine's **Diagnostics → Copy report**. Viewer zero-copy
acceptance needs positive imported lines and zero CPU-copied pixel bytes.
The [Pixel checks](plan.md#pixel-test-handoff) cover the full candidate.

## Build requirements

Use the Gradle 9.3.1 wrapper in this directory with JDK 17 or later, Android
SDK Platform 37.0, Build Tools 37.0.0 and NDK r28c on a Linux x86-64 build
host. The app targets API 37 and supports API 30 or later. Release packages
use `arm64-v8a`.
Use the x86-64 debug build for virtual-device diagnostics.

## Engine sources

Consume QEMU's normal `android-arm64` platform archive from its
`sgi-origami-11.1.90-N` release. QEMU release engineering builds it from
`sgi-origami` with CHD and `--with-coroutine=asm`. Android app development
does not build QEMU or maintain `android-qemu-spike`.

Keep the current pin until a corrected normal archive qualifies and the
frontend dependency lands. The [release handoff](RELEASE-HANDOFF.md#qemu-release-session)
records the published archive's remaining failures. Then run
`cargo xtask bump qemu TAG` for the qualified release. It writes the Android
archive URL and SHA-256 in `runtime.lock` and removes the hand-maintained
`[qemu.android]` digests and `tracked_revision`. Staging and APK verification
check the archive and assembly coroutine proof. The
[release checks](plan.md#android-release-checks) list the device gates.

The workspace takes its exact Iris revision from `Cargo.lock` and
`crates/origami-iris/Cargo.toml`. The public `iris-network-gate` branch
contains that revision. The verified bundle in
`android-iris-audio-readiness-source-20261205` reconstructs the current pin
from public base `7c40a3b4c8289052b34f258a194299d183254e94`. Its checksum is in
`build/iris-source.lock`. For a local mirror build, import that bundle
and mount the mirror in the build container.

```sh
env CARGO_NET_GIT_FETCH_WITH_CLI=true GIT_ALLOW_PROTOCOL=file:https \
  GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0="url.file://$IRIS_GIT_REPO.insteadOf" \
  GIT_CONFIG_VALUE_0=https://github.com/jamesbraid/iris \
  cargo tree --locked -p origami --features iris -i iris --target aarch64-linux-android
```

Set `IRIS_GIT_REPO` to the absolute path of the mounted repository. Record the
product, QEMU and Iris revisions, native toolchain and dependency locks in the
release receipt. The Origami infrastructure branch `emdash/android-tc623`
records the separate Android Emulator 37 Next Generation setup.

## Assemble the APK

In the Linux build container, select the Android API 30 NDK compiler
and build libchd from source. Run Cargo separately for the runner and
the JNI library. Combining the packages enables Iris's native-activity
dependency in JNI, which makes the Android loader look for `android_main`.

For a release, set `ORIGAMI_NOTICES` to the absolute path of the combined
Android notices file before building JNI. Use the native, Rust, and Maven
notices for the locked inputs together with the [runtime supplement](notices/README.md).
The JNI build embeds that file in the Licences screen.

```sh
ANDROID_NDK_BIN="$ANDROID_NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$ANDROID_NDK_BIN/aarch64-linux-android30-clang"
export CC_aarch64_linux_android="$CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"
export CXX_aarch64_linux_android="$ANDROID_NDK_BIN/aarch64-linux-android30-clang++"
export AR_aarch64_linux_android="$ANDROID_NDK_BIN/llvm-ar"
export LIBCHDMAN_FORCE_SOURCE=1

cargo build --locked --release --target aarch64-linux-android -p origami --bin origami --features iris
cargo build --locked --release --target aarch64-linux-android -p origami-ffi --lib \
  --no-default-features --features qemu,iris,render,android-hardware-buffer
```

From the product repository, generate the shared Indy and Octane2 artwork
with `cargo xtask stills`. The task verifies the archive in `runtime.lock`
and writes the light and dark row and hero images. A native-only diagnostic
can use placeholders when the generated images are absent.

After the corrected normal Android QEMU release is pinned in `runtime.lock`,
stage its archive with the runner and JNI library. The staging script checks
the archive checksum, receipt, ABI, dependencies, 16 KiB alignment and
coroutine proof, then generates the matching Kotlin bindings. QEMU comes from
the release owner.

```sh
apps/android/stage-native.sh "$STAGED" "$ORIGAMI_FFI" "$ORIGAMI_RUNNER" \
  --qemu-archive "$QEMU_ARCHIVE" "$ANDROID_NDK"
(cd "$STAGED" && sha256sum -c native.sha256)
(cd apps/android && ./gradlew --no-daemon :app:assembleRelease -PorigamiArtifacts="$STAGED")
```

`STAGED` is an absolute path and must not exist before staging. The unsigned
APK is `app/build/outputs/apk/release/app-release-unsigned.apk` under the
Android project directory. At the final release-candidate stage, after the
runtime and device checks, build in two clean workspaces with identical native
inputs and locks. Compare the unsigned APK hashes before signing. Different
incremental build histories can change the DEX and ART profile.

Android uses the same version text as the desktop apps. Set
`ORIGAMI_VERSION` to the recorded desktop build version when assembling
from an archive. In a Git checkout, Gradle uses the nearest release tag
and its commit suffix, including the dirty marker for tracked edits.

Android also needs a numeric update code. A full Git checkout supplies
it from the commit count. Use `-PorigamiVersionCode=CODE` when the source
lacks full Git history or to continue an existing Preview update sequence.
Use a code higher than the last APK signed for that application ID.
History consolidation can lower the default commit count. Use the existing
override for an upgrade from a pre-consolidation preview with the same
application ID and signer. Record that override in its build receipt.

## Assemble a sideload preview

Pass `-PorigamiPreview=true` to `:app:assembleRelease` to build the ARM64
preview with package ID `fans.irix.origami.preview` and the label
Origami Preview. Use `-PorigamiVersionCode=CODE` with a higher code than
the preceding preview. Sign updates with the same certificate.

The preview omits the encrypted Play Console dependency metadata from
the APK signing block because that metadata changes between otherwise
identical builds. Keep the dependency locks and third-party notices.
Production APKs and Android App Bundles keep the Gradle defaults.

Verify a signed sideload update using its Preview certificate fingerprint.

```sh
./verify-apk.py "$PREVIEW_APK" "$ANDROID_SDK_ROOT/build-tools/37.0.0" \
  "$PREVIEW_CERT_SHA256" --preview --previous-apk "$PRIOR_PREVIEW_APK"
```

## Sign and verify the release

Use the maintained Android release keystore and its independently recorded
SHA-256 certificate fingerprint. Supply `ORIGAMI_ANDROID_KEYSTORE_PASSWORD`
through the signing environment. The signing command uses
`ORIGAMI_VERSION` or the same Git description as the build and checks
it against the APK version name. Set `ORIGAMI_VERSION` when signing
outside a Git checkout. The receipt records the name and numeric code.

```sh
./sign-apk.sh app/build/outputs/apk/release/app-release-unsigned.apk \
  "$OUTPUT" "$ANDROID_SDK_ROOT/build-tools/37.0.0" "$KEYSTORE" "$CERT_SHA256"
```

For a release, set `ORIGAMI_ANDROID_REPRODUCED_APK` to the unsigned
APK from the second clean workspace. The command compares the two
unsigned inputs before signing.

The output directory contains `origami-android-arm64.apk` and `receipt.json`.
The receipt records the signing certificate, the signed and unsigned
APK hashes, each native file's hash, and the pinned QEMU catalogue digest. When supplied, the second APK
hash is recorded after the comparison passes.
Pass the previous signed APK as the last argument when preparing an update.
Signing verifies the application ID and certificate of both APKs and requires a
higher `versionCode`. The receipt includes the previous APK hash and version.

### Build a hosted release candidate

The **Android release candidate** workflow verifies the native
bundle before assembly. Supply either a run ID for the
`origami-android-native-inputs` artifact in the same GitHub repository
or an approved HTTPS staging URL reachable by a GitHub runner. The
URL can appear in Actions logs, so omit usernames, passwords, and
signed query strings. The archive has five required entries.

- `product-revision`, with the full Git commit used for the native build.
- `product-version`, the version used to build the runner, without `v`.
- `native/`, the complete output of `stage-native.sh`, including `native.sha256`.
- `qemu-source.tar.gz` and `notices.txt`, matching `release-inputs.lock`.

A stripped QEMU release also needs `qemu-system-mips64-unstripped` at the
bundle's top level when the archive lacks the required defined symbol.
Its hash must match the release receipt. The candidate and release jobs
carry this file through verification. [Archive contract](release-contract.md)

Once the workflow is on GitHub's default branch, dispatch it at the
exact product revision with the input source, bundle SHA-256, and
intended version without `v`. An unsigned development run builds one
APK. A final signed candidate uses two clean builds at the same commit
and compares their unsigned APKs before signing. Its first job also
runs the JVM tests and assembles the instrumentation APK. Both modes
take the update code from full Git history.

For signing, tag the intended release commit
`android-candidate-<version>` and dispatch at that tag with signing
selected. Configure the protected `android-release` environment
with a tags-only `android-candidate-*` deployment rule. It supplies
`ORIGAMI_ANDROID_KEYSTORE_BASE64` and `ORIGAMI_ANDROID_KEYSTORE_PASSWORD`.
Set the maintained certificate fingerprint in the repository variable
`ORIGAMI_ANDROID_CERT_SHA256`. After Pixel qualification, create the
public `v<version>` tag at the same commit.
If a production Android release already exists, supply its tag so the
signer checks update compatibility. The signed candidate is retained
as the `android-signed-candidate` artifact.

Qualify that exact signed APK on the Pixels before tagging. Set the
repository variables `ORIGAMI_ANDROID_CANDIDATE_TAG`,
`ORIGAMI_ANDROID_CANDIDATE_RUN_ID`, and
`ORIGAMI_ANDROID_QUALIFIED_APK_SHA256` for the release. Include the
leading `v` in the tag variable. The publisher
checks a successful candidate run at the tag's source revision and
matches the qualified APK digest before adding its assets. Publishing
`v0.8.0` requires all four Android release assets listed below.

### Prepare release assets

Use these filenames for a tagged release. Replace `<version>` with
the tag version without its leading `v`.

| Asset | Filename |
|---|---|
| Maintained-signed APK | `origami-<version>-android-arm64.apk` |
| Receipt from the signing script | `origami-<version>-android-arm64-receipt.json` |
| QEMU corresponding-source bundle | `origami-<version>-android-qemu-source.tar.gz` |
| Combined notices from the JNI build | `origami-<version>-android-notices.txt` |

The GitHub publish job takes the maintained certificate fingerprint
from the repository variable `ORIGAMI_ANDROID_CERT_SHA256`. For an
Android release payload it verifies the APK and its signing receipt,
the full source archive and its QEMU manifest, and the complete
notices in the JNI library. The published checksums cover those
verified files.

Copy the verified source archive and notices byte for byte into the
asset directory. When an input changes, verify the corresponding
source rebuild or the embedded notices before updating
`release-inputs.lock`.

## Capture device evidence

Use the serial shown by `adb devices -l` to select the Pixel. After installing
the signed APK, verify the bytes Android installed and save the receipt.

```sh
adb -s "$DEVICE_SERIAL" install -r "$SIGNED_APK"
./verify-apk.py "$SIGNED_APK" "$ANDROID_SDK_ROOT/build-tools/37.0.0" \
  "$CERT_SHA256" --adb-device "$DEVICE_SERIAL" > device-receipt.json
```

Include `--preview` and the Preview certificate fingerprint for a Preview
APK. For a separately signed test package, use
`--application-id "$TEST_APPLICATION_ID"` and the certificate fingerprint
from that APK's receipt.

When testing an update, add `--previous-apk "$PRIOR_APK"` and save a device
receipt from before installing the update as well.

The verifier checks the installed base APK against the signed file and
records the selected ADB serial, Android build fingerprint, API, ABI,
kernel architecture, page size and whether Android reports QEMU flags. Keep the receipt with
the guest screenshots, renderer counters and input, audio, network and
lifecycle results from the [Pixel test handoff](plan.md#pixel-test-handoff).
