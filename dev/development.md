# Developing Origami

[Contributing](../.github/CONTRIBUTING.md) covers changes and bug reports.
The [user guide](../docs/usage.md) covers running downloaded archives.
[Developer experience](developer-experience.md) says what the developer tools must do.

## Build identity

`origami --version` (also `origami version`) prints three lines: Origami,
QEMU and Instigator. Each executable carries its own build identity.
Origami uses Git tags: `v0.2.0` at a release, `v0.2.0-5-gabc1234` after it,
and a `-dirty` suffix for tracked local edits. Without a version tag it uses
the commit ID. Builds without Git metadata report `unknown`.

Create an annotated `vX.Y.Z` tag on the product commit to select a release.
That commit also selects the QEMU and Instigator pins, and its `CHANGELOG.md`
needs an `## X.Y.Z - YYYY-MM-DD` section, which becomes the release notes.
Rename `## Unreleased` and open a fresh one above it. The section opens with
a one-sentence summary, then Breaking, Features, Changed and Fixes, leaving
out empty ones. Build from the tag,
run the tests, then package those binaries. Rebuild after adding or changing
a tag so the embedded version matches the archive version.
Cargo's `0.0.0` is a package placeholder. The Git tag owns the release version.
`cargo xtask dist` reads the description when it runs and names the archive
`origami-cli-<version>-<platform>` and its top-level directory
`origami-cli-<version>`,
where `<version>` is the description without the `v` (`0.4.1`, or
`0.4.0-5-gabc1234` between releases, with `-dirty` after tracked edits).

## Build the product

The product is a Cargo workspace. It builds neither QEMU nor Instigator: it
pins their published releases in `runtime.lock` (a QEMU release from
[qemu-sgi-origami](https://github.com/jamesbraid/qemu-sgi-origami/releases)
and an Instigator release from
[instigator](https://github.com/jamesbraid/instigator/releases)), and a
small task runner, `xtask`, downloads, verifies and lays them out. Install a
Rust toolchain (1.95 or newer) and nothing else. The apps' console also
needs [Zig](#the-consoles-terminal-library).

```sh
cargo xtask runtime   # download and verify the pinned releases; print the tree
cargo xtask test      # cargo test, then the runtime contract tests on that runtime
cargo xtask dist      # release build plus archive under target/dist/
cargo xtask bump qemu sgi-origami-11.1.50-2    # move a pin
cargo xtask bump instigator v0.5.1
cargo xtask stills    # make the apps' machine pictures from the pinned archive
```

The apps' machine pictures come from the hinv-stills archive that
`runtime.lock` pins by version and sha256. `cargo xtask stills` writes them
into `resources/identity/stills/` (git-ignored); run it once before building
`origami-gtk`, which embeds them. The macOS build script and `cargo xtask dist --app` run it
themselves; the CI jobs that build the Windows app on a runner without a
compiler make the pictures in their Linux job and ship them as `stills/` with
the natives. Run it before a plain `dotnet build` of the Windows app. To move the pin, set the
version, URL and sha256 under `[stills]` by hand.

Plain `cargo test` needs no download. `origami-gui` is not a default member (it builds Slint and wgpu); select it with `-p origami-gui`. `cargo xtask dist` writes
`origami-cli-<version>-<platform>.tar.gz` (`.zip` on Windows)
for the platform it runs on: `linux-x86_64`, `linux-arm64`, `macos-arm64`,
`macos-x86_64`, `windows-x86_64` or `windows-arm64`. The archive holds
`origami-cli-<version>/` with:

- `bin/origami` and `bin/instigator`;
- `libexec/origami/` with `qemu-system-mips64`, `qemu-img`,
  `qemu-sgi-machine-init` and, on Windows, QEMU's DLLs;
- `share/origami/qemu/keymaps/`;
- `share/origami/licenses/`, which gathers the licences from both archives
  and from this repository.

A QEMU release archive has a fixed layout: `bin/{qemu-system-mips64,
qemu-img,qemu-sgi-machine-init}` (plus DLLs on Windows), `share/qemu/keymaps/`
(`share/keymaps/` in releases before 11.1.90) and `licenses/`. `xtask` moves
them to the paths above. It ships no firmware and no shared libraries: the
host provides its display, audio and system libraries, as the QEMU
repository's packaging notes describe.

### The console's terminal library

The apps' serial console runs on Ghostty's terminal library through the
[`libghostty-vt`](https://crates.io/crates/libghostty-vt) crate, whose build
script clones Ghostty at the commit the crate pins and compiles it. Building
`origami-terminal`, or anything that depends on it (`origami-ffi`,
`origami-gtk`, `origami-gui`), needs `git` and Zig 0.15 (0.15.2 or a later
patch) on `PATH`, and the network on the first build. `.cargo/config.toml`
keeps the library optimised in debug builds.

- Linux and Windows: the 0.15.2 archive from
  [ziglang.org](https://ziglang.org/download/).
- macOS: that archive cannot link against the SDK of Xcode 26.4 or newer.
  Use an older Xcode (`DEVELOPER_DIR`), or on Apple silicon
  `brew install zig@0.15`, which is patched for it.
- Android: the build also needs `ANDROID_NDK_HOME` naming the pinned NDK.
  `cargo xtask` sets it.

### iris

`cargo build --release --features iris` links the iris emulator into the `origami` executable, for the machines the `indy` preset makes. iris is a git dependency of `crates/origami-iris` at an exact commit of `jamesbraid/iris` (the `origami/zero-copy` branch, which carries patches we do not send upstream), and the two `[patch.crates-io]` entries in the workspace `Cargo.toml` repeat iris's own for `winit` and `block`. Move the pin in its own change. Only the runner process (`origami serve`) links iris; the crate's engine half, which front ends use to start a machine, does not. The `iris` test runs the engine contract suite and the core against a real iris machine, and takes a picture from its display socket: `cargo test --features iris --test iris`. `cargo test -p origami-iris` runs the display conformance suite against iris's push host with synthetic boards. `cargo run --release -p origami-iris --example v4_shot -- SOCKET OUT.ppm` is a bare viewer for a running machine.

### Before a QEMU release exists, or for a QEMU change

To try a QEMU change, run its build directory. There is nothing to package:

```sh
origami run -m my-octane -d --ephemeral --qemu ~/qemu/build
```

`ORIGAMI_QEMU` does the same for every command. The build directory supplies `qemu-system-mips64`,
`tools/sgi/qemu-sgi-machine-init` and, if it has one, `qemu-img`. QEMU finds its
own keymaps through `qemu-bundle/`, which Meson fills with absolute links to
the source tree. Only `--display vnc` reads them. A tree built in a container
at another path therefore cannot serve `--display vnc`: use the default
display and `origami vnc`.

To test the packaged product with the change, build an archive in a QEMU worktree (`python3 packaging/sgi-package.py`; see
`packaging/README.md` there) and pass it in:

```sh
cargo xtask dist --qemu-archive /path/to/sgi-origami-<version>-linux-x86_64.tar.gz
```

`--qemu-archive` works with `runtime`, `test` and `dist`, and replaces the
QEMU pin for that run.

### App packages

`cargo xtask dist --app` adds the native app to the same tree and writes
`origami-<version>-<platform>.tar.gz` (`.zip` on Windows and macOS). It needs the app in the checkout: `crates/origami-gtk` on Linux
(GTK 4.14 and libadwaita 1.6 come from the host), `apps/macos` on macOS (the
archive holds `Origami.app` with the tools beside its executable, ad hoc
signed unless [signing](#code-signing) is on) and `apps/windows` on Windows.
The Windows app is `Origami.exe`,
which cannot share a directory with `origami.exe`, so it lives in `app/` and
finds the tools in the sibling `bin`. Release packages carry no Slint.
`cargo test -p xtask -- --ignored` checks the notices; it fetches every
dependency, including git ones, so the default test run skips it.

The Windows runner has no compiler. Build the Rust parts elsewhere with
`cargo xtask dist --app --platform windows-x86_64 --target x86_64-pc-windows-gnu
--prebuild DIR` (which installs `uniffi-bindgen-cs`, pinned in
`xtask/src/bindings.rs`, into `target/tools`), then run the cross-built
`DIR/xtask.exe dist --app --prebuilt DIR` on Windows, where `dotnet publish`
builds the app. `.github/workflows/package-windows.yml` does both.

Windows arm64 builds natively on a Windows on Arm host, so there is no
prebuild step: `cargo xtask dist --app` does it all. No Instigator release has
a Windows arm64 archive, so `runtime.lock` pins that platform to a source
commit instead, and `cargo xtask runtime` builds it with Go (`git` and `go`
must be on PATH).

### Instigator's install configurations

The install recipes embed the YAML files in `resources/instigator/configs`
and the NFS and frame tests replay transcripts under
`crates/*/tests/data`, so `cargo test` needs nothing from Instigator's
repository. They are copies from the pinned Instigator release.
`cargo xtask runtime` fails if the configs differ from the ones in the pinned
archive, and `cargo xtask bump instigator TAG` refreshes them. Refresh the
transcripts by hand when Instigator changes them.

## Build identity of the pieces

`origami --version` prints the same lines as the apps' About and Diagnostics: it
asks QEMU and Instigator at their launch paths, including
`ORIGAMI_RUNTIME_DIR` for QEMU. QEMU reports `(sgi-origami <release>)`, taken
from the release tag; Instigator reports its release tag. The core library
embeds its Git description through `vergen-gitcl`, and every front end shows it.

## macOS, Linux and Windows

Each platform builds natively with Cargo: Apple Silicon or Intel on macOS 15
or newer, x86-64 or arm64 Linux, and x86-64 or arm64 Windows with the MSVC
toolchain.
Native guest graphics and input remain unqualified on macOS and Windows. The Linux release needs
the host's PulseAudio and ALSA client libraries, X11 and udev; the QEMU
release is built on an older glibc so it runs on current distributions. SDL
uses the host's display and input services.

## Android

The Android app is a Gradle project in `apps/android`: Kotlin and Jetpack
Compose over the same core as the other apps, bound through `origami-ffi`
with UniFFI. QEMU and Iris run on the device as child processes of the app.
It targets API 37 and runs on API 30 or later. Release packages are
`arm64-v8a`; a bare `assembleDebug` packages `x86_64`, for an emulator's
instrumented tests.

Build on x86-64 Linux with JDK 17 or later, a Rust toolchain with the
`aarch64-linux-android` target, [Zig](#the-consoles-terminal-library), and an Android SDK that `ANDROID_HOME` (or
`ANDROID_SDK_ROOT`) names, holding Platform 37.0, Build Tools 37.0.0 and NDK
r28c (28.2.13676358). `cargo xtask setup android` installs those, and the Rust
toolchain pinned in `apps/android/ci/rust-version` with that target, fetching the
command-line tools into `ANDROID_HOME` first when it has none. The SDK versions are in
`apps/android/ci/sdk-pins`. It takes parts: `sdk` (the three packages), `build-tools`
alone, `emulator` (the emulator, platform tools and the API 34 x86-64 system image) and
`rust`; with none it does `sdk` and `rust`. A package counts as installed when its
`package.xml` is there, and concurrent runs on one SDK take turns. `--default` also makes
the pinned toolchain rustup's default, which CI does and a developer's machine should be
asked for. `--check` installs nothing and names each missing package, exiting non-zero.
The release signing job installs the build tools with a few lines of shell reading the
same pins, and Rust only after the keystore is removed, so no cargo build script runs
while it is on disk. The `apps/android` directory has the Gradle 9.3.1 wrapper.

### Building in a container

```sh
cargo xtask container -- dist --app --platform android-arm64 --debug --out DIR
```

runs the `cargo xtask` command after the `--` in a container, which is how to
build the APK on a machine without the JDK, NDK and pinned Rust. The image
comes from `apps/android/ci/Containerfile` with the Rust version in
`apps/android/ci/rust-version`, and is built when the local store lacks it.
`--image REF` names another image, which is pulled if it is not local and must
have that Rust. The command fetches `v*` tags the checkout lacks, and mounts the
checkout, its git directory and the `--out` directory, which it makes absolute
first. Files and directories named by `--qemu-archive`, `--prebuilt`, `--arm64`,
`--x86_64`, `--unsigned`, `--previous` and `--qualified` are mounted read-only, and a missing one is an error; no other
path is visible in the container. `HOME`, the JDK's home, Cargo, the target
directory and `GRADLE_USER_HOME` share one cache (`--cache DIR`, default
`~/.cache/origami-android-build`), so later builds reuse the downloads. The
Android SDK is in that cache too (`sdk/`), not in the image: the first `dist`, `ndk-cargo`
or `verify-apk` run on a machine downloads about 1.5 GB into it, so it needs the network. The
container's process limit is 32768 and its memory 48 GiB
(`--pids-limit`, `--memory-gib`): Gradle starts threads per CPU, and under
podman's default of 2048 processes a build on a 224-CPU host ended with "unable
to create native thread".

`CONTAINER_ENGINE` names the engine, `podman` by default. The command tells
podman and Docker apart by what `--version` prints, and runs as your user with
`--userns=keep-id` under rootless podman and `--user UID:GID` otherwise. Only
rootless podman 5.8 on Linux has been run; Docker and rootful podman are
untested. Hosts with SELinux enforcing and Windows hosts are refused. The host
needs a Rust toolchain only to run xtask.

### Debug APK

```sh
cargo xtask dist --app --platform android-arm64 --debug [--out DIR]
```

writes `origami-<version>-android-arm64-debug.apk`, built like the release APK
but through Gradle's debug variant with `-PorigamiDebugApp=true`, which only
this command passes. Its package is `fans.irix.origami.debug` and its label is
"Origami (debug)", so it installs beside a release app. It is signed with
`apps/android/debug.keystore`, a key checked in on purpose: its password
(`android`) is public, it is for debug builds only and never signs a release,
and because every machine and CI run uses it, `adb install --user current -r` updates a debug
build in place whoever built the old one. The task fails unless the APK is
signed by that key alone (certificate SHA-256
`74d45111c38df1856efece34f461da59929c10262c79feb42f542ccfeacddae0`). It does
not check the byte-for-byte reproducibility a release does. A bare `assembleDebug`, and the instrumented
tests and `apps/android/ci/release-boot.sh` that build on it, keep the release
package `fans.irix.origami` and the x86_64 libraries.

### Release APK

```sh
cargo xtask dist --app --platform android-arm64 [--qemu-archive FILE] [--out DIR]
```

writes the unsigned `origami-<version>-android-arm64.apk` to `DIR` (default
`target/dist`). The task does this, in order:

- QEMU comes from the `android-arm64` archive in the `qemu.platforms` table of
  `runtime.lock`, built by QEMU's release process like the desktop archives, or
  from `--qemu-archive`. The task checks the archive against the lock's hash
  and its `android-build-receipt.json`: a clean CHD build with assembly
  coroutines, whose program hashes match the archive and whose
  `qemu-system-mips64` defines the coroutine switch symbol.
- The runner (`origami`) and the JNI library (`origami-ffi`) are cross-built
  with the NDK's API 30 compilers, in separate Cargo runs. Together they turn on
  Iris's native-activity dependency in the JNI library, and Android's loader
  then looks for an `android_main` that is not there; the task refuses a
  library that needs one. Each library must be an AArch64 ELF with 16 KiB
  segment alignment whose dependencies are bundled or in the NDK's API 30
  sysroot.
- `cargo xtask bindings check --library LIB` generates Kotlin (from LIB), Swift and C#
  and fails on an item they do not all declare unless
  `crates/origami-ffi/bindings/surface-allowlist.txt` names it.
- `cargo xtask bindings kotlin --library LIB --out DIR` generates the Kotlin bindings
  from the JNI library, and the machine pictures come from `cargo xtask stills`
  as for the other apps.
- Gradle assembles the release APK from a copy of `apps/android`. A release
  version (below) is assembled twice from fresh copies, and the task fails if
  the two APKs differ. With `ORIGAMI_GRADLE_OFFLINE=1` every Gradle call runs with
  `--offline`; CI sets it when the Gradle cache is an exact hit, so a release never
  reaches a public repository.
- It then checks the APK. `aapt2` must report the package `fans.irix.origami`
  with the checkout's version name, no debuggable flag, minimum API 30, target
  API 37 and native libraries extracted at install. The native libraries and
  `assets/qemu` files must be the archive's.

`cargo xtask ndk-cargo SUBCOMMAND ARGS...` runs Cargo for
`aarch64-linux-android` with the same NDK compilers, for checks such as
`cargo xtask ndk-cargo clippy --locked -p origami --bin origami --features iris`.

The version text is the same as for the desktop apps: the description of the
nearest `v*` tag, with `-dirty` for tracked edits. A commit with several tags
takes the pushed one (`GITHUB_REF_NAME` on a tag run), else the highest, so a
`vX.Y.Z` beats its `-rcN` at the same commit even though `actions/checkout`
leaves it lightweight and `git describe` prefers an annotated tag. `cargo xtask
dist` passes that version to every build as `ORIGAMI_VERSION`. Android also wants a
numeric update code, which `cargo xtask dist` derives from that version and
passes to Gradle as `ORIGAMI_VERSION_CODE`. For `X.Y.Z` it is
`X*1000000 + Y*10000 + Z*100 + 99`; for `X.Y.Z-rcN` it ends in `N` instead of
`99`, so codes rise through the candidates to the release. A build after a tag
takes that tag's code. A version that is not a tag description, such as the
bare commit a shallow clone reports, has no code and the build fails: build
from a clone with its `v*` tags. Gradle itself, run without the variables,
uses code 1 and the name `unknown`.

Running Gradle by hand with `-PorigamiPreview=true` builds the sideload
preview, with package ID `fans.irix.origami.preview` and the label Origami
Preview, so it installs beside a release. `cargo xtask dist` and
`verify-apk` refuse that package.

An APK must be signed before Android installs it. `assembleDebug` signs with
Gradle's debug key. A release APK is signed by the Release workflow on `v*`
tags (see [Code signing](#code-signing)): `build/sign/android-sign.sh` aligns it
with `zipalign` for 16 KiB pages and signs it with `apksigner`, and then
`build/sign/android-verify.sh` runs

```sh
cargo xtask verify-apk APK --cert SHA256 [--unsigned APK] [--previous APK] \
  [--qualified APK] [--qemu-archive FILE]
```

This fails unless the APK is signed by the certificate with that SHA-256
fingerprint alone, is 16 KiB aligned, is named for the checkout's version with
its version code, and carries the QEMU archive's files and no native library
beyond the ones the app ships. With `--previous`, the
earlier release's APK must have the same signer and a lower version code, so
the new one installs as an update. With `--qualified`, the release candidate's
APK, which must be signed by the same certificate, is the one tested on
devices: the APK must carry its native libraries byte for byte, except
`liborigami.so` and `liborigami_ffi.so`, which embed the version text and need
only the same Rust toolchain, the one in `apps/android/ci/rust-version` that
the build and sign jobs install. It prints a JSON receipt of the
certificate, the version, the QEMU archive, each native file and the APKs it
was given.

Gradle checks every Maven artifact against `apps/android/gradle/verification-metadata.xml`,
on top of the versions `app/gradle.lockfile` pins. After changing a
dependency or a plugin, regenerate both: run the tasks CI runs with
`--write-verification-metadata sha256`, for example

```sh
./gradlew -PorigamiArtifacts="$STAGED" --write-verification-metadata sha256 \
  :app:assembleRelease :app:testDebugUnitTest :app:assembleDebugAndroidTest
```

in a staged setup like the one below. Gradle fetches `aapt2` for the host, so
the file also lists the macOS and Windows jars by hand: add theirs, from
`dl.google.com`, when the `aapt2` version changes.

### Launcher icon

The launcher icon's layers in `apps/android/app/src/main/res` are generated from
the app icon, `resources/linux/icons/hicolor/scalable/apps/fans.irix.Origami.svg`.
Run `cargo xtask icons` after changing the SVG and commit the result;
`cargo xtask icons --check` fails when the output is stale. It runs in
`app-android.yml`, `bindings.yml` and `gtk.yml`, beside `cargo xtask tokens --check`.

### Android cfg guard

`cargo xtask check android-cfg` keeps Android-only code in a short list of adapter files. It lexes
the tracked `.rs` files and manifests and counts, per file, the cfg predicates (`#[cfg]`,
`#[cfg_attr]`, `cfg!`, `[target.'cfg(..)']` tables) that name `target_os = "android"` and give a
different answer on Android than on Linux for some setting of their other atoms. `any(linux,
android)` does not count; `all(any(linux, android), not(linux))` does. A comment or string never
counts. `xtask/data/android-cfg-allowlist.txt` lists each file's count, and counts only go down: an
unlisted file with a site fails, a count above the list fails, and so does a count below it, so
whoever removes Android code lowers or deletes that file's line in the same change. Adding a file
or raising a count needs the review of whoever owns the list. A predicate it cannot parse, or a
cfg value written with an escape, fails the whole check on purpose: a skipped site could hide
Android code. The `android-cfg.yml` workflow runs it on every change.

### Tests and debug builds

JVM and device tests run from `apps/android` against native files staged
outside the project: the JNI library built with `cargo xtask ndk-cargo build`,
and the Kotlin bindings generated from it. `.github/workflows/app-android.yml`
runs the first three steps below, then the JVM tests and the build of the
instrumented tests, on Forgejo and on GitHub:

```sh
cargo xtask ndk-cargo build --locked -p origami-ffi --lib --no-default-features \
  --features qemu,iris,render,ghostty
cargo xtask bindings kotlin --out "$STAGED/kotlin" \
  --library target/aarch64-linux-android/debug/liborigami_ffi.so
cd apps/android
./gradlew :app:testDebugUnitTest -PorigamiArtifacts="$STAGED"        # JVM tests
```

The JVM tests need no device. The instrumented tests drive the screens and
the service against the fake engine, so they need a different library from
the release one: `apps/android/ci/instrumented-stage.sh STAGED` builds it for
`x86_64-linux-android` (the fake engine), generates its
Kotlin bindings and stages the pictures. The run script passes a listener that sets `WGPU_DEBUG=0` in the app's
process, since the shader debug information wgpu adds with debug assertions
crashes the emulator's SwiftShader. Build the debug app and test APKs with `-PorigamiArtifacts=STAGED`,
boot an emulator with `apps/android/ci/instrumented-emulator.sh` (phone
`1080 2400 420`, tablet `2560 1600 320`) and run
`apps/android/ci/instrumented-run.sh OUT`. It runs each test class in its own
process, reruns a skipped test alone for the ones that only run when selected
by name, then runs all classes in one process, which finds state one class
leaks into the next. The library-empty tests stop and remove every machine in
the app under test, so run the suite only on an emulator or a device whose
Origami has no machines you want, never through `connectedAndroidTest` on a
phone with real ones. Install APKs by hand with `adb install --user current -r`:
plain `adb install` also installs for every other user and work profile on the device,
and the scripts here all pass `--user current`. They bound every adb call: one that stays silent
fails the run as `STALLED`, and a run past `DEADLINE_SECONDS` fails as `DEADLINE`. Either leaves
`evidence*.txt` (processes, load, emulator log, logcat) beside the results.
The `instrumented` job of `app-android.yml` does this on
a phone emulator on Forgejo's `podman-kvm` runner, the only one with
`/dev/kvm`. It runs only when dispatched. The tests that boot a guest (`privateQemu`, `privateIris`,
`realRuntime`, `privateGuestDisplay`, `overlayProbe`, `realDns`,
`nativeDns`) need QEMU, Iris and a disk, and stay skipped there. The debug
build packages `x86_64` libraries. None of this is a
guest boot: before a release, boot an IRIX disk on Indy and Octane2 and check
that Diagnostics shows imported frames and no CPU-copied pixel bytes. Shared Rust code is covered by
`cargo xtask test`; the Android-only crates (hardware-buffer display, Vulkan,
DNS) compile only for the Android target.

Iris runs its MIPS interpreter with instruction fusion on Android. Its JIT is
not enabled. The display protocol between the runners and the app is in
[`android-hardware-buffer.md`](../crates/origami-display/android-hardware-buffer.md).

### Booting a published APK

`apps/android/ci/release-boot.sh APK OUT` installs a published (or CI-built) APK on an
x86_64 Android 14 emulator that translates arm64 code, with KVM, then runs
`HardwareGuestTest` against the APK's own native files: an Octane2 from the published
IP30 PROM and IRIX 6.5.30 disk, to the serial login prompt. Run it
from a checkout of the APK's commit, since the Kotlin bindings and tests come from the
checkout. The `Release boot (Android)` workflow does this on a GitHub runner, from a
release tag (checked against its SHA256SUMS) or a Build run's APK. With `ANDROID_RELEASE=1`,
which the workflow sets for a release, the script fails unless the APK is validly signed
with the certificate in `ANDROID_CERT_SHA256`. This is an emulator, not a device: Vulkan
comes from SwiftShader.

A power-off test that outlasts `POWER_OFF_TIMEOUT` is stopped, and the script first saves
`power-off-evidence/` (or `power-off-busy-evidence/`) beside the other results: the device's
process list with each process's state and wait channel (`evidence-ps.txt`), logcat, ANR traces
and the host's load.

### Starting child processes

On an x86_64 emulator the app's arm64 code runs through a translator
(`libndk_translation.so`). A `fork` from translated code can leave the child waiting forever,
before `exec`, on a translator lock another thread held at the fork, so QEMU never starts. A
test binary that spawned with plain std `Command`, with no `pre_exec`, hung in 15 of 15 runs
with one busy thread and with four. `posix_spawn` hangs the same way. The measurements are in
the evidence store under `android-translator-fork-20261212`.

So no code of ours forks on Android. The app's Java runtime forks in native code, and
`SpawnService` (started by `openAndroidCore`) starts every child: the core in the app and the
runner, which has no Java runtime of its own, both send it a command over the Unix socket named
by `ORIGAMI_SPAWN_SERVICE`, in the core's socket directory. With no service, or one that stays
silent for 30 seconds, a start fails with that message; nothing falls back to std. The service
answers only to the app's own uid, checked on every connection. `ManagedChild::spawn` starts a
child through `crates/origami-machine/src/spawn_backend.rs`, the one file that names Android for
it: off Android it uses std's `Command`, on Android the service. The client is
`spawn_backend/android_spawn.rs`, built for Android and under `cargo test`.

- Java closes every descriptor above 2, so a child gets its standard streams only. Each reaches
  it as a path to `/proc/self/fd/N` that Java opens again: a file or a pipe, never a socket, and
  with its own file offset. QEMU binds the display socket itself instead of inheriting the
  runner's, and the viewer retries until it can connect.
- A tied child dies when its connection to the service closes, which replaces
  `PR_SET_PDEATHSIG`. When the app dies, the system kills its whole cgroup, which holds the
  runner and QEMU (`ProcessList.killProcessGroup` and `Process.sendSignalToProcessGroup`, called
  from `ProcessRecord.killProcessGroupIfNecessaryLocked`, which `killLocked` and `appDiedLocked`
  both reach).
- Java reports a child's exit as its code or 128 plus the signal, so the Rust side reads
  129 to 192 as a signal. No child of ours exits with such a code.
- The translator reads `NDK_TRANSLATION_GUEST_LD_LIBRARY_PATH`, not `LD_LIBRARY_PATH`, for a
  program started from native code, so the service renames the loader variables on a host whose
  first ABI is not arm64.

The wire format is big-endian. The client sends `OSP1`, the body length and the descriptors
(SCM_RIGHTS), then the body: u8 tied; the program; u32 n and n arguments; u32 n and n (key,
value) pairs, the whole environment; u8 has_cwd and the directory; three u8 for stdin, stdout and
stderr (0 for /dev/null, 1 for the next descriptor). Each string is a u32 length and its bytes.
The reply is `0` and an i32 pid, or `1`, an i32 errno (0 if none), a u16 length and a message.
After `0` the service sends an i32 Java exit value when the child ends, then closes. The client
byte `K` kills the child, and closing the connection kills a tied one.

`apps/android/ci/spawn-bench.sh OUT` is the regression test, run by the `instrumented` job of
`app-android.yml` after the other device tests and by hand on a booted emulator. It builds an
arm64 debug app and test APK with the fake engine, so the process is translated on an x86_64
emulator. Four native threads keep running freshly generated arm64 code while `SpawnBenchTest`
starts `/system/bin/true` through `ManagedChild::spawn` 30 times; each start must exec and end
within 15 seconds. `SpawnServiceTest` runs in the ordinary instrumented run and needs no
translation. Below API 33 `Process.pid()` is missing, so the service reads it from the process
object; run `SpawnServiceTest` on an API 30 image when that code changes.

## Machine list and state

The CLI reads its machine offerings from the QEMU it launches. It starts that
QEMU with no machine and asks for `query-sgi-machines` over QMP each time a
command needs an offering. A QEMU pin change that alters the machine list therefore
changes the offerings without a frontend edit, and a frontend change that
needs new machine list data needs the matching QEMU pin.

The CLI reads schema 5, in which QEMU lists its products and modules and
answers `check-sgi-machine` for one whole machine, and version 3, which the
pinned release still reports. It refuses any other. The Rust tests read
`tests/fixtures/describe-mips64.json` and `describe-mips64el.json`, a schema 5
QEMU's own replies with its answers for the machines the tests use:

```sh
tests/fixtures/generate-machines.py QEMU-SYSTEM-MIPS64 > tests/fixtures/describe-mips64.json
```

`tests/fixtures/sgi-machines.json` is an excerpt of the pinned release's version 3
reply. It goes with version 3 when the pin moves.

Anything that needs the full machine list belongs in the runtime contract
tests below, which query the real QEMU.

`create` runs `qemu-sgi-machine-init` from beside QEMU to build a machine's
storage, and launches attach each storage item in the machine list as a block node of
the same name. `cargo test` runs the component tests in `tests/cli` against
`origami-fake` (`tests/bin/fake.rs`), a test-only binary that acts as QEMU,
qemu-img, the init tool and Instigator under their names, so it needs neither
a QEMU download. `ORIGAMI_FAKE` makes it misbehave: see the
header of `tests/bin/fake.rs`. `cargo build` builds it too; the release archive
does not carry it.

The ignored tests in `tests/runtime` are contract tests. They check that every
starter preset names an offering of the real machine list, then create, reopen
and start each paused (`-S`) with the real tools, start each network mode that
needs no host device, check that the fake's machine list is cut from the real
one, and upgrade and start older machines. To run them against an existing
runtime directory holding `qemu-system-mips64`, `qemu-img` and
`qemu-sgi-machine-init`:

```sh
ORIGAMI_RUNTIME_DIR="$(cargo xtask runtime)/libexec/origami" \
  cargo test --test runtime -- --include-ignored
```

## The runner and its control plane

`origami run` starts one runner process per machine (`origami serve`). It owns
the engine and serves HTTP on a loopback port and a private Unix socket. The
command line, `origami mcp` and the apps are its clients. Where to change what:

| Part | Code |
|---|---|
| Runner, console sharing, `guest`, `input` and `debug` operations | `crates/origami-host` |
| HTTP server, client, request types and `/openapi.json` | `crates/origami-protocol` |
| Symbol and crash decoding | `crates/origami-debug` |
| Starting QEMU and talking to it | `crates/origami-qemu` |
| Command line and MCP server | `src/cli.rs`, `src/main.rs`, `src/mcp.rs` |

`tests/cli/snapshot.rs` compares help and messages with
`tests/fixtures/cli-snapshot.txt`. After an intended change, run it once with
`ORIGAMI_UPDATE_SNAPSHOT=1` and review the diff.

## Integration and acceptance tests

Two test targets boot real IRIX guests with a built product, and are ignored
by a plain `cargo test`. `tests/integration` runs guests on networks with real
peers: on Linux a bridge with a tap device per guest and dnsmasq and unfs3 in a
network namespace, on macOS socket_vmnet with dnsmasq, on Windows user-mode
networking and a TAP-Windows6 probe. `tests/acceptance` installs IRIX from the
public media on an Origin 200. Both need `ORIGAMI_PRODUCT` (an extracted
archive) and `ORIGAMI_WORK`; [the integration README](../tests/integration/README.md)
has the variables, the tests and the Linux lab. GitHub runs them from
`integration-network.yml` daily and `acceptance-install.yml` weekly, each only
when `main` has moved:

```sh
ORIGAMI_PRODUCT=/path/to/extracted/origami-<version> ORIGAMI_WORK=/scratch/it \
  cargo test --test integration -- --ignored --test-threads=1 lab_probe lan_tap
```

### Live-guest workflow tests

`tests/workflows` drives the `origami` command and `origami mcp` against one
booted IRIX guest: exec, file copies, a peripheral on a bound serial port, live
debugging with GDB attached, and the MCP tools. It needs an IRIX disk that boots
an Origin 200, which it does not write to, and takes about ten minutes. Two tests
copy the disk first and check that `--overlay` and `--ephemeral` leave it unchanged:

```sh
ORIGAMI_RUNTIME_DIR="$(cargo xtask runtime)/libexec/origami" \
ORIGAMI_WORKFLOW_DISK=/path/to/ip27-irix.qcow2 \
  cargo xtask test --only workflows
```

`ORIGAMI_WORKFLOW_GFX_DISK` (an Octane disk) adds the desktop and VNC test, and
`ORIGAMI_IRIS` (an iris executable) adds the comparison of the two engines.
`ORIGAMI_WORKFLOW_QEMU_BUILD` (a QEMU Meson build directory) adds a boot on that
build with `--qemu`.
Without a disk every test is listed as ignored.

## Display protocol version 4

`origami-display` holds the version 4 viewer library (`v4`),
`origami-display-producer` the producer library and a reference producer, and
`display-conformance` the suite any producer must pass. `cargo test` runs the
suite against the reference producer in both host styles (it pulls lines, or
its host pushes pictures). To run it against another producer started with the
test extension on, for QEMU `-device display-shm,path=SOCK,x-test=on,heads=16`:

```sh
cargo run --release -p display-conformance -- --socket SOCK
cargo bench -p display-conformance --bench viewer_frame
```

Restart the producer for each run: head numbers are never reused, so a run
leaves fewer heads for the next. The queue-overflow check needs the producer to
read about 260,000 reports; `CONF_OVERFLOW_SECS` raises its 45 second budget,
and a skipped check fails the run unless `--allow-skips` is given.

The frame plane speaks version 4 to a QEMU that has the `display-shm` device
and version 3 to an older one: `qom-list-types` on a machine-less QEMU decides,
once per QEMU binary. For version 4 the runner listens on `state/display.sock`
and passes the socket down (`-device display-shm,fd=N`), so a viewer can connect
before QEMU is ready and the runner removes the socket when the machine ends.
The viewer's GPU imports the shared-memory slots where it can and lends each
back when it has read it: Vulkan host memory on Linux (asked for as `RW_PIXELS`,
because the driver pins host memory for writing) and Metal no-copy on macOS
(not yet run). Otherwise the changed lines are copied. Windows stays on version
3 until the version 4 session library and QEMU's producer support it.
`crates/origami-ffi/tests/qemu_boot.rs` boots an Octane2 and an IRIX desktop
through the C frame plane on either; its header lists the variables.

With the `iris` feature the ffi crate also hosts iris machines: the runner
(an `origami` built with `iris`) serves protocol 4, and the frame plane attaches
over the socket like a viewer, so a machine's pictures and input reach
`origami_view_present` as QEMU's do. iris's producer publishes only on a real
change; the login caret's blink still wakes a viewer about twice a second. iris
composes the whole board whenever a viewer waits, which costs iris's own thread
and is not measured here.

`crates/origami-ffi/tests/iris_boot.rs` boots an Indy from the published IRIX 5.3
disk (`irix-images/find --machine indy --release 5.3`). It is ignored by default
and needs a Vulkan device, an X server (Xvfb is enough), ImageMagick's `import`
and these variables: `ORIGAMI_BIN`, an `origami` built with `iris`;
`ORIGAMI_GUI_TEST_DIR`, a directory for the machine; `ORIGAMI_TEST_DISK`, the
disk, which is copied so its writes stay in a diff beside the copy; and
optionally `ORIGAMI_TEST_DISK_SHA256`. Run it with `cargo test -p origami-ffi
--release --features iris --test iris_boot -- --ignored --nocapture`; the
numbers it prints start with `MEASURE`.

`crates/origami-ffi/tests/cube_view.rs` draws the cube in an X11 window through
the same functions with a fake machine: it reads back each scene in both
appearances, drives the pointer, steps scenes, reflects the fake machine's
screen, and measures CPU while turning, flung, at rest and hidden. It is
ignored by default and needs a Vulkan device and an X server. Run it with
`cargo test -p origami-ffi --release --features fake --test cube_view --
--ignored --nocapture`; `ORIGAMI_CUBE_SHOTS` names a directory for PNG
screenshots and `ORIGAMI_CUBE_SECS` the length of the turning measurement. The
GPU time of the cube pass is `cargo test -p origami-render --release gpu_time --
--ignored --nocapture`. Both print lines starting with `MEASURE`.

## Licenses and dependency sources

The Origami CLI, Instigator and original Origami additions to QEMU use
BSD-3-Clause. QEMU as a whole uses GPLv2. Upstream and adapted code retain
their existing licenses. The QEMU release's `qemu.LICENSE.origami.paths` lists original files
covered by the BSD grant, and `qemu.LICENSE.origami` contains its terms.
Archives install the QEMU release's `licenses/` (which include each C
library's `copyright` file), Instigator's licence, `THIRD_PARTY_NOTICES` and
`QEMU_SOURCE.txt` (the exact source tag of the bundled QEMU and its link,
from `runtime.lock`) under `share/origami/licenses/`. The notices file is
maintained by hand: update it when a Rust crate or Go module is added or
changes license.

The apps' Acknowledgements and Licences sheets come from one document,
`origami_credits_json`, built by `crates/origami-credits` from
`resources/credits/credits.toml` (the people and projects), `scenes.json`,
`runtime.lock` and the notices. An app build reads the notices that
`cargo xtask dist --app` generates for that package (`ORIGAMI_NOTICES`), so the
Licences sheet lists the crates the package links; a plain `cargo build` reads
the repository's file. A new bundled component needs a group in
`THIRD_PARTY_NOTICES`, or an entry in `credits.toml` if it has no group there.

QEMU statically links a patched libslirp. Its pinned source and patch are in
the QEMU repository's `subprojects/` at the release tag named in
`runtime.lock`.

## Release archive workflow

`.github/workflows/build.yml` is a reusable workflow. On each of
ubuntu-24.04, ubuntu-24.04-arm, macos-15, macos-15-intel, windows-latest and windows-11-arm it checks out the product, runs
`cargo xtask test` and `cargo xtask dist`, and uploads
`origami-<platform>` containing the archive. It also runs
`cargo xtask dist --app` and uploads `origami-app-<platform>`: the GTK tarball
on Linux, the `.app` zip on macOS (ad hoc signed, or Developer ID signed and notarized), and the WinUI app zip on
Windows, whose Rust parts are cross-built with MinGW on Linux first. An
`app-android` job runs `cargo xtask dist --app --platform android-arm64` and
uploads the unsigned `origami-app-android-arm64` APK, with the Rust toolchain
pinned in `apps/android/ci/rust-version`.
A last job joins the arm64 and x86_64 macOS packages with
`cargo xtask universal` (every Mach-O through `lipo`, then one ad hoc
signature) into `origami-macos-universal`, which is what a release publishes
for macOS; the thin ones stay artifacts. A release has `SHA256SUMS` only, no
per-file checksums. The signing step is `universal::sign`, between the join
and the zip.
`.github/workflows/release.yml` calls it for `v*` tags and publishes a GitHub
release with the ten archives, the two Windows installers, the Android APK and
`SHA256SUMS`, and the `CHANGELOG.md` section for that version. Pushes to `main` on GitHub run
`build.yml` too, so the native Windows and macOS tests fail on the push that broke them;
pull requests do not. Running the Release workflow by hand (Actions, or
`gh workflow run release.yml --ref BRANCH`) is a dry run: it builds every
package unsigned, checks the ten archives, the installers and the APK are named for `git describe` and
sums them, and stops before upload, signing, notarization, the tap and the F-Droid repository.
Both runs first check that the QEMU in `runtime.lock` builds its display producer from the
same tree as this commit (`.github/scripts/check-producer-pin.sh`).

Cut a release candidate only from a commit whose dry run passed, and after starting a
machine in the dry run's own macOS app, Windows app and APK. A boot through the `origami`
command does not count: the apps hand QEMU their display socket, which the command does not.
On a Mac, `Origami.app/Contents/MacOS/OrigamiApp --selftest MACHINES OUT` starts the first
machine in MACHINES; its `start-returns` and `emulator-up-by-event` steps must pass. Fix
everything one dry run finds before running the next.
Forgejo's required check is `cli.yml`: formatting, Clippy and
`cargo test` on Linux. `app-android.yml` lints the Android Rust with the NDK,
checks the launcher icon and runs the JVM tests, and `bindings.yml` and `gtk.yml`
check the generated design tokens and the icon (`cargo xtask tokens --check`,
`cargo xtask icons --check`).

Each job also extracts its archive to a path with spaces and checks that
`origami version` reaches QEMU and Instigator. Boot checks are the functional
tests below. Run artifacts contain archives and SHA-256 files. Firmware and
guest media are not included.

### Code signing

`v*` tag builds sign the macOS and Windows archives and the Android APK. Their jobs run in the
`release` environment, which holds the signing secrets and variables and allows
only `v*` tags. Other runs (manual runs on
a branch, forks, the nightly checks) never enter it, build unsigned and say so
in a notice. A tag build fails if signing is only partly configured or any
signing step fails. A tag build with nothing configured fails on macOS, which
would publish unsigned archives, and skips Windows signing with a notice.
Android fails the same way: a tag build never publishes an unsigned APK.
The scripts are in `build/sign/`. They unpack an archive, sign it and pack it
again before `SHA256SUMS` is computed at publish. macOS is signed once, in the
`macos-universal` job after `cargo xtask universal` joins the two builds, so the
thin per-architecture packages stay ad hoc signed. Windows is signed after the
build, by the four-leg `sign-windows` job in `release.yml`, which re-uploads each
Windows artifact; only that job requests `id-token: write`.

Environment secrets: `MACOS_CERT_P12_BASE64` (Developer ID Application
certificate and key), `MACOS_CERT_PASSWORD`, `APPLE_TEAM_ID`, `ASC_KEY_ID`,
`ASC_ISSUER_ID` and `ASC_KEY_P8_BASE64` (App Store Connect key for
`notarytool`). Every Mach-O is signed inside out with the hardened runtime
and a timestamp; only `qemu-system-*` gets the `com.apple.security.cs.allow-jit`
entitlement, which QEMU's TCG needs for its `MAP_JIT` code buffer (split-wx is
off by default in a release build, so the `MAP_JIT` path is the one taken; a
`debug_tcg` build or `-accel tcg,split-wx=on` would also need
`allow-unsigned-executable-memory`). The app is notarized and stapled; the
command-line archive is notarized but cannot be stapled. After signing, the job
starts the signed `qemu-system-mips64` once (`build/sign/macos-smoke.sh`).

Windows signing uses Azure Artifact Signing over OIDC, with no stored secret.
Environment variables `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_SUBSCRIPTION_ID`,
`AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT` and `AZURE_SIGNING_PROFILE`.
The Entra app's federated credential subject must be the one GitHub presents,
which for this repository carries immutable IDs:
`repo:jamesbraid@251628/origami@1396565476:environment:release`. A login that
fails with AADSTS700213 prints the subject it saw. The app needs the Artifact
Signing Certificate Profile Signer role. Only PE files with no signature yet
are signed, which leaves Microsoft's own DLLs alone.

The Android APK is signed by the `sign-android` job in `release.yml`, which
downloads the unsigned APK, signs it with `build/sign/android-sign.sh`, checks
it with `build/sign/android-verify.sh` and re-uploads it. The keystore secrets are
in the signing step alone, which runs no Cargo, so no dependency's build script
sees them; the check that builds xtask gets only the certificate fingerprint.
The `release` environment holds the secrets
`ANDROID_KEYSTORE_BASE64` (the release keystore, base64 encoded) and
`ANDROID_KEYSTORE_PASSWORD`. The repository variable `ANDROID_CERT_SHA256`
pins the certificate's SHA-256 fingerprint: `cargo xtask verify-apk` fails
unless that certificate alone signed the APK, and an APK signed by another key
could not update an installed Origami. The script writes the keystore to the
runner's temporary directory with mode 600, and `build/sign/android-cleanup.sh`
removes it even when signing fails. Keep an offline backup of the key. Losing it
ends updates for every installed copy, so do not rotate or re-create it without
that backup.

Every `vX.Y.Z` tag, a hotfix included, needs a `vX.Y.Z-rcN` tag on the same
commit, so tag and build the release candidate first and the release later at
that commit. `build/sign/android-previous.sh` then downloads the candidate's APK
from its GitHub release page, and the release must carry its native libraries.
Keep the candidate's release page until the release built from it is published:
deleting it breaks that release. The script checks that the tag being released
points at the checked-out commit, not what `git describe` names: `actions/checkout`
refetches a tag ref by commit and so makes it lightweight, and `git describe`
prefers an annotated candidate at the same commit to a lightweight tag. The script
also downloads the previous release's APK to check the new one can update it. It
fails on any `gh` or network error: only a release listing no APK counts as having none. A `-rcN` tag skips the
candidate check, and a candidate publishes as a prerelease with the notes of the
`## X.Y.Z` section of `CHANGELOG.md`, so write that section before the first
candidate. The signing receipt is printed in the job's log.

### F-Droid repository

After `publish`, the `fdroid` job in `release.yml` rebuilds Origami's F-Droid repository from scratch
and `fdroid-deploy` publishes it with GitHub Pages at `https://jamesbraid.github.io/origami/fdroid/repo`.
No APK is kept in git. Like `tap` the job runs in the `release` environment and only for an
unsuffixed `v*` tag, so a release candidate leaves the repository alone.
`.github/scripts/update-fdroid.sh` (tested by `build/tests/test_update_fdroid.py`) takes the newest
three non-prerelease releases that carry an APK, checks each APK against its release's `SHA256SUMS`,
and runs `fdroid update` to sign the index (`index-v1.jar` and the `entry.jar` of index v2). It
publishes only after three checks: both jars are signed by the key pinned in
`FDROID_INDEX_CERT_SHA256`, the index lists exactly those releases, and each is signed by
`ANDROID_CERT_SHA256`. The triggering tag must be among them, and an older release drops out when a
newer one arrives. Each run replaces the whole Pages site of this repository, so anything else
published there would have to join the same artifact.

Pages deploys only for the repository whose workflow runs, so the site is this repository's.
The repository's `config.yml`, category and anti-feature definitions and app description
(`metadata/fans.irix.origami.yml`) are in `.github/fdroid/repo-config/`, copied into a working
directory by the job. `fdroid update` reads `config.yml` inside the container that holds the index
keystore, so those files must come from the reviewed workflow commit and not from another repository.
The `github-pages` environment allows deployments from `v*` tags only. It is a job of its own
because a job has one environment, and `release` holds the secrets. The repository URL is inside
the signed index, so changing it means readding the repository on every device.

fdroidserver is Debian trixie's package, 2.4.2-1, installed in a container built from
`.github/fdroid/Dockerfile`; the runner's own package is older. The base image is pinned by digest
and every package comes from a dated snapshot.debian.org archive, so a later Debian point release
cannot break the build after a tag. The image build runs the packages' install scripts in a step with
no secret. `fdroid` and `keytool` then run in that image through `.github/fdroid/run.sh`, which
passes in only the two password variables and mounts the current directory. That directory is the
working directory, so the container sees the settings and, for the length of the run, the keystore.
To move to a newer fdroidserver, change the version and the snapshot date together. Both jobs share
the `fdroid-pages` concurrency group, so two release tags in quick succession deploy in order and a
pending older run is dropped, its releases being in the newer one.

The index key is not the APK key, so a lost index key means readding the repository, not losing
app updates. The `release` environment holds the secrets `FDROID_KEYSTORE_BASE64` (a PKCS12
keystore with alias `fdroid`) and `FDROID_KEYSTORE_PASSWORD` (its store and key password), and the
repository variable `FDROID_INDEX_CERT_SHA256` pins the index certificate. The keystore is written to
the checkout with mode 600 and removed by a step that runs even on failure. No step that runs Cargo
or the image build sees it.

## Machine window behaviour

What the machine window must show is one table in the core,
`crates/origami-core/src/behaviour.json` (served by `origami_core::behaviour`,
the `origami_behaviour_json` function and GTK's `behaviour` automation
request). A row is a situation (display scale, the picture pane's size, an
action: resize, a View menu item, zoom, a restart, a tab switch) and the
picture rectangle, whole-pixel steps and window-frame change it must give,
in device pixels, written out rather than computed. Each app's self-test
drives the real window through real commands and resizes and reads back the
renderer's last picture rectangle, its surface and the window frame; a row
whose pane the window cannot reach, or that needs more screen than the run
has, or that is for another display scale, is skipped and listed. The run fails if
fewer than six rows ran (two on Windows).

- Linux: the `behaviour` scenario of `crates/origami-gtk/ci/driver.py` (Xvfb, a
  real PROM picture), at 1x and at `GDK_SCALE=2`.
- Windows: `BehaviourSelftest.cs`, run inside the fake-engine self-test on a
  1280x1024 fake machine, in the runner's real work area. The window has a minimum size
  and a small screen a maximum, so a Windows runner reaches few panes: those rows are skipped
  with the reason, and the rows with no pane of their own (zoom, Fit, 2x, reattach, a new run) are that
  job's floor of two.
- macOS: `OrigamiApp --selftest-display DIR OUT`, run by `apps/macos/ci.sh` after the
  headless self-test; the window is real and on screen, the visible frame fixed at
  2800x2000 points. Fake-engine builds only.

`cargo xtask selftest --display [--out DIR]` builds that fake-engine app on a Mac
and runs the same table on the Mac's own screen, so a Retina display is covered by
whoever has one. It writes the JSON lines (`selftest-display.jsonl`), the renderer's
picture (`display-picture.png`) and a screenshot of the window (`display-window.png`,
which needs screen-recording permission for the terminal) to `DIR/readbacks`, and prints
that path. On other systems it says where the equivalent run is.

Only the Linux job can force a 2x display (`GDK_SCALE=2`). The macOS and Windows
runners run the rows for the scale they have, which is 1x unless the log says
otherwise.

## App screenshots

`tools/screenshots` regenerates `docs/images/app/`, the pictures in the
[app guide](../docs/app.md) and the changelog. Run the `screenshots` workflow on GitHub
(Actions, Run workflow), then `tools/screenshots pull` to collect its Linux,
CLI, macOS and Windows sets; `tools/screenshots --help` lists the commands that
make one platform's set locally. The Linux set is the `docs` scenario of
`crates/origami-gtk/ci/driver.py`, run on lavapipe like the workflow, so About
shows the plain dialog. A new picture goes in the table in `tools/screenshots`
and in the page that shows it.

The Android set is not in the workflow, because it needs a device with a disk to
boot. With the Octane2 set up and the device on `adb devices -l`, run
`tools/screenshots android --serial SERIAL`. It names each screen, waits while you
show it, takes it with `adb exec-out screencap` and collects the set. To collect
pictures taken another way, use `--from DIR`. The instrumented tests under
`apps/android/app/src/androidTest` also write component captures, but those use
a fake engine and a small density, so they are for checking layouts, not for the
guide.

Each job of the `screenshots` workflow also holds the main window with a running
machine (`linux-running`, `windows-running`, `macos-running`) against the stored
picture in `tests/screenshots/` with `tools/screenshots compare`: it fails when
more than 15% of pixels differ by more than 32 levels in a channel, or the size
differs, and uploads a diff picture. The stored pictures come only from a workflow
run's artifacts: `tools/screenshots baseline --run RUN_ID` writes them. Run it, and
commit the result, when the window is meant to look different.

## Functional tests

A functional test is a full-machine boot. `tests/functional` boots a published
IRIX 6.5.30 disk on each system in `tests/data/systems.toml` and checks login,
`uname -m`, `hinv`, a network address, a ping, NFS reads and writes, a CD-ROM
read and a clean halt. A trial is an (engine, system) pair named
`<engine>::<family>::<system>`; QEMU is the only engine with a driver, and a
row that names another engine is listed as ignored. The `functional` workflow
runs them nightly on Linux, macOS and Windows against the built archive.
Adding a system is a row in `systems.toml`.

They test an extracted product archive, so without `ORIGAMI_PRODUCT` every
trial is listed as ignored. Locally, with a product tree that has `bin/origami`
and `libexec/origami/`:

```sh
ORIGAMI_PRODUCT=/path/to/origami-<version> \
ORIGAMI_FUNCTIONAL_DISKS=/path/to/disk-cache \
  cargo test --test functional -- qemu::ip27::
```

The disk is 1.6 GB: it is downloaded once into `ORIGAMI_FUNCTIONAL_DISKS` and
checked against the hash in `systems.toml`. `ORIGAMI_FUNCTIONAL_WORK` holds the
machines and the PROM cache and `ORIGAMI_FUNCTIONAL_OUT` receives each trial's
`results.json` and console log. Trials run one at a time. A system whose disk
is not published, or that names an engine without a driver, is listed with the
reason and never runs.

### Booting a published release

A manual `functional` run with `release` set (for example `v0.8.0-rc1`) builds nothing.
Each job downloads that GitHub release's asset with `gh release download`, checks it
against the release's `SHA256SUMS`, which guards against corruption and not tampering,
and runs the same trials. The trial runner and `systems.toml` come from the dispatched
ref, so dispatch it on the release's tag. The 10 jobs are the Linux x86_64 and arm64 CLI
and app tarballs, the Windows x86_64 and arm64 CLI zips and silently installed
`-setup.exe` installers, and the macOS universal CLI archive on an arm64 and an Intel
runner. With `release` empty the three commit-built jobs run as before.

`signed` makes the run fail unless the binaries are the owner's. On Windows every PE file
must be Authenticode-valid, and a file Microsoft did not sign must carry the common name
in the repository variable `WINDOWS_PUBLISHER` (default `James Braid`); a setup must also be
timestamped. On macOS every Mach-O must pass `codesign --verify --strict` and
`-R=notarized`, with a Developer ID Application authority, the hardened runtime and the
Apple team id in the repository variable `MACOS_TEAM_ID` (the `macos_team_id` input
overrides it). The published app zip must also pass `stapler validate` and `spctl` as
"Notarized Developer ID". `check_the_checks` also shows the checks reject a changed
Windows binary and an ad-hoc signed macOS binary and app.
