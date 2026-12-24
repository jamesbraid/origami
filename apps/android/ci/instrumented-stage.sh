#!/bin/sh
# usage: instrumented-stage.sh STAGE_DIR: stage the fake-engine JNI library, bindings and pictures for x86_64;
# then run Gradle with -PorigamiArtifacts=STAGE_DIR. Needs ANDROID_HOME and Rust's x86_64-linux-android target.
set -eu
stage=${1:?usage: instrumented-stage.sh STAGE_DIR}
: "${ANDROID_HOME:?set ANDROID_HOME}"
repo=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)
triple=x86_64-linux-android
# The NDK version is the one the release build uses.
ndk=$(sed -n 's/^\(pub \)\{0,1\}const NDK: &str = "\([^"]*\)";$/\2/p' "$repo/xtask/src/android.rs")
[ -n "$ndk" ] || { echo "no NDK version in xtask/src/android.rs" >&2; exit 1; }
llvm=$ANDROID_HOME/ndk/$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin
target=${CARGO_TARGET_DIR:-$repo/target}
mkdir -p "$stage"
stage=$(CDPATH= cd -- "$stage" && pwd)
cd "$repo"

# Else the terminal library's Zig build takes the newest NDK under ANDROID_HOME.
export ANDROID_NDK_HOME=$ANDROID_HOME/ndk/$ndk
# The tests need the fake engine (machines "fake.1"), not QEMU.
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER=$llvm/${triple}30-clang
export CC_x86_64_linux_android=$llvm/${triple}30-clang
export CXX_x86_64_linux_android=$llvm/${triple}30-clang++
export AR_x86_64_linux_android=$llvm/llvm-ar
# libchdman-rs has no prebuilt for Android, so it builds from source.
export LIBCHDMAN_FORCE_SOURCE=1
cargo build --locked --target $triple -p origami-ffi --lib --no-default-features \
    --features fake,render
lib=$target/$triple/debug/liborigami_ffi.so
mkdir -p "$stage/jniLibs/x86_64"
cp "$lib" "$stage/jniLibs/x86_64/"
# AndroidHardwareBufferProtocolTest runs this producer test binary from the app's library directory.
exe=$(cargo test --locked --target $triple -p origami-display-producer --lib --no-run 2>&1 | tee /dev/stderr \
    | sed -n 's/^ *Executable unittests .*(\(.*\))$/\1/p')
cp "$exe" "$stage/jniLibs/x86_64/libahbproducer-test.so"
# AndroidHardwareImportTest runs the render crate's tests, which import real hardware buffers.
exe=$(cargo test --locked --target $triple -p origami-render --lib --no-run 2>&1 | tee /dev/stderr \
    | sed -n 's/^ *Executable unittests .*(\(.*\))$/\1/p')
"$llvm/llvm-strip" --strip-debug -o "$stage/jniLibs/x86_64/libahbrender-test.so" "$exe"
cargo xtask bindings kotlin --out "$stage/kotlin" --library "$lib"

# What xtask's APK staging copies for the app's pictures.
cargo xtask stills
id=resources/identity
mkdir -p "$stage/assets/identity/stills"
cp $id/cube-dark-256.webp "$stage/assets/identity/"
cp $id/stills/manifest.json "$stage/assets/identity/stills.json"
cp -R $id/scenes "$stage/assets/identity/scenes"
(cd $id/stills && find . -name '*@2x.png' -exec cp --parents {} "$stage/assets/identity/stills/" \;)

# The app copies QEMU's release manifest before it opens the core; the fake engine ignores its contents.
mkdir -p "$stage/assets/qemu"
echo '{}' > "$stage/assets/qemu/release.json"
